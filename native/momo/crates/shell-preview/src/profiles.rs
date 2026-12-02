//! Opt-in persistent Preview profiles (absorb item 77 unit 19, P03·P04): each one a folder of its own under
//! `<userData>/preview-profiles/<id>/`, whose `browser/` is the user-data directory of that profile's own Chromium
//! (so its cookies, storage, HTTP sign-ins and extensions never meet another profile's or the ephemeral Preview's) and
//! whose `extensions/<key>/` hold validated copies of the unpacked extensions the person added to that profile alone.
//!
//! Ids are 32 lowercase hex characters made here, never a name or a path from a caller, so no id can climb out of the
//! root; every folder is checked to be a real folder (no symbolic link or Windows junction) before it is used or
//! removed. Deleting a profile removes its folder for good (no archive, no trash) and answers only once it is gone;
//! a folder that could not be removed stays listed as `deleting` and is removed when the store next opens. The list
//! is `profiles.json` (0600), written whole through a temporary file.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::{Error, Result};

/// The folder under Momo's userData that holds every persistent Preview profile.
pub const ROOT: &str = "preview-profiles";
/// The partition name main gives a persistent profile's session: `preview-profile-<id>`.
pub const PARTITION_PREFIX: &str = "preview-profile-";
const REGISTRY: &str = "profiles.json";
const BROWSER: &str = "browser";
const EXTENSIONS: &str = "extensions";
const STAGING: &str = ".staging-";
pub const MAX_PROFILES: usize = 16;
pub const MAX_NAME: usize = 40;
pub const MAX_EXTENSIONS: usize = 20;
const MAX_EXTENSION_FILES: usize = 5_000;
const MAX_EXTENSION_BYTES: u64 = 128 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_EXTENSION_NAME: usize = 120;
/// How long a removal keeps retrying a folder a just-ended browser still holds (Windows keeps handles briefly).
const REMOVE_ATTEMPTS: u32 = 20;
const REMOVE_PAUSE: Duration = Duration::from_millis(150);

/// API permissions that reach past one page: an extension asking for any of them is added only with the owner's
/// explicit consent.
const DANGEROUS_APIS: &[&str] = &[
    "<all_urls>",
    "browsingData",
    "clipboardRead",
    "contentSettings",
    "cookies",
    "debugger",
    "declarativeNetRequestWithHostAccess",
    "desktopCapture",
    "downloads",
    "history",
    "identity",
    "management",
    "nativeMessaging",
    "pageCapture",
    "privacy",
    "proxy",
    "scripting",
    "tabCapture",
    "tabs",
    "topSites",
    "webNavigation",
    "webRequest",
    "webRequestBlocking",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Extension {
    /// Momo's own key for the copy (its folder name), 32 lowercase hex.
    pub key: String,
    /// Chromium's id once the profile's browser loaded it.
    pub id: Option<String>,
    pub name: String,
    pub version: String,
    pub permissions: Vec<String>,
    pub dangerous: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub created: u64,
    /// The folder could not be removed yet; the next open removes it.
    pub deleting: bool,
    pub extensions: Vec<Extension>,
}

/// A validated extension copy waiting for the owner's decision (`commit_extension` or `discard_extension`).
#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub token: String,
    pub profile: String,
    pub name: String,
    pub version: String,
    pub permissions: Vec<String>,
    pub dangerous: Vec<String>,
}

pub struct Store {
    root: PathBuf,
    profiles: Vec<Profile>,
    /// Chromium ids revoked while their profile's browser was not running: uninstalled when it next starts.
    revoked: Vec<(String, String)>,
}

/// A 32-character lowercase hex id: the only spelling a profile, an extension key or a staging token has.
pub fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The session partition of profile `id`.
pub fn partition(id: &str) -> String {
    format!("{PARTITION_PREFIX}{id}")
}

/// The profile id a partition names, when it is a well-formed persistent Preview profile partition.
pub fn profile_of(partition: &str) -> Option<&str> {
    partition
        .strip_prefix(PARTITION_PREFIX)
        .filter(|id| valid_id(id))
}

/// A symbolic link, or on Windows any reparse point (a junction or a mount point included).
pub fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_reparse_point(meta)
}

#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

fn new_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut out = String::with_capacity(32);
    for salt in [0u64, 1] {
        // RandomState carries per-process random keys from the OS.
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(now);
        hasher.write_u64(count);
        hasher.write_u64(salt);
        hasher.write_u32(std::process::id());
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn io(context: &str, error: std::io::Error) -> Error {
    Error::new("failed", format!("{context}: {error}"))
}

fn private_dir(path: &Path) -> Result<()> {
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder
        .create(path)
        .map_err(|e| io("Preview profile folder", e))
}

/// `path` is a real folder (not a link), directly inside `parent`.
fn real_child_dir(parent: &Path, path: &Path) -> Result<()> {
    if path.parent() != Some(parent) {
        return Err(Error::new(
            "invalid",
            "a Preview profile folder escapes its root",
        ));
    }
    let meta = std::fs::symlink_metadata(path).map_err(|e| io("Preview profile folder", e))?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(Error::new(
            "invalid",
            "a Preview profile folder is not a real folder",
        ));
    }
    Ok(())
}

/// Removes `path` (a real folder inside `parent`) and answers once it is gone. Links inside are removed, never
/// followed (`remove_dir_all` does not descend into them).
fn remove_real_dir(parent: &Path, path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(io("Preview profile folder", error)),
        Ok(_) => real_child_dir(parent, path)?,
    }
    let mut last = None;
    for attempt in 0..REMOVE_ATTEMPTS {
        match std::fs::remove_dir_all(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => last = Some(error),
        }
        if !path.exists() && std::fs::symlink_metadata(path).is_err() {
            return Ok(());
        }
        if attempt + 1 < REMOVE_ATTEMPTS {
            std::thread::sleep(REMOVE_PAUSE);
        }
    }
    Err(Error::new(
        "busy",
        format!(
            "the Preview profile's files could not all be removed{}",
            last.map(|e| format!(": {e}")).unwrap_or_default()
        ),
    ))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// A host pattern that reaches every site (or local files): `<all_urls>`, `*://*/*`, `https://*/*`, `file:///*`.
fn broad_host(pattern: &str) -> bool {
    if pattern == "<all_urls>" {
        return true;
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    if scheme == "file" {
        return true;
    }
    let host = rest.split('/').next().unwrap_or("");
    host == "*" || host.is_empty()
}

fn valid_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.len() <= 5
                && part.bytes().all(|b| b.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
                && part.parse::<u32>().is_ok_and(|n| n <= 65_535)
        })
}

/// Reads an extension's `manifest.json`: its name, version and every permission it asks for, with those that need the
/// owner's consent. A malformed manifest is refused.
pub fn read_manifest(bytes: &[u8]) -> Result<(String, String, Vec<String>, Vec<String>)> {
    let manifest: Value = serde_json::from_slice(bytes)
        .map_err(|_| Error::new("invalid", "the extension's manifest.json is not valid JSON"))?;
    let object = manifest
        .as_object()
        .ok_or_else(|| Error::new("invalid", "the extension's manifest.json is not an object"))?;
    let version_of_manifest = object.get("manifest_version").and_then(Value::as_u64);
    if !matches!(version_of_manifest, Some(2 | 3)) {
        return Err(Error::new(
            "invalid",
            "the extension's manifest_version must be 2 or 3",
        ));
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty() && name.chars().count() <= MAX_EXTENSION_NAME)
        .ok_or_else(|| Error::new("invalid", "the extension's manifest has no usable name"))?
        .to_owned();
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .filter(|version| valid_version(version))
        .ok_or_else(|| Error::new("invalid", "the extension's manifest has no valid version"))?
        .to_owned();
    for key in [
        "permissions",
        "optional_permissions",
        "host_permissions",
        "optional_host_permissions",
        "content_scripts",
    ] {
        if object.get(key).is_some_and(|value| !value.is_array()) {
            return Err(Error::new(
                "invalid",
                format!("the extension's manifest {key} is not a list"),
            ));
        }
    }
    let mut permissions = Vec::new();
    for key in [
        "permissions",
        "optional_permissions",
        "host_permissions",
        "optional_host_permissions",
    ] {
        permissions.extend(object.get(key).map(strings).unwrap_or_default());
    }
    if let Some(scripts) = object.get("content_scripts").and_then(Value::as_array) {
        for script in scripts {
            permissions.extend(strings(&script["matches"]));
        }
    }
    permissions.sort();
    permissions.dedup();
    let dangerous = permissions
        .iter()
        .filter(|permission| {
            DANGEROUS_APIS.contains(&permission.as_str()) || broad_host(permission)
        })
        .cloned()
        .collect();
    Ok((name, version, permissions, dangerous))
}

/// Copies the extension folder `source` into `target` (a new private folder), refusing any link, any special file and
/// anything past the size limits; what is copied is what was checked.
fn copy_extension(source: &Path, target: &Path) -> Result<()> {
    let mut stack = vec![PathBuf::new()];
    let mut files = 0usize;
    let mut bytes = 0u64;
    while let Some(relative) = stack.pop() {
        let from = source.join(&relative);
        let entries = std::fs::read_dir(&from).map_err(|e| io("extension folder", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| io("extension folder", e))?;
            let name = entry.file_name();
            let child = relative.join(&name);
            if child
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
            {
                return Err(Error::new(
                    "invalid",
                    "the extension has an unusable file name",
                ));
            }
            let meta =
                std::fs::symlink_metadata(entry.path()).map_err(|e| io("extension file", e))?;
            if is_link(&meta) {
                return Err(Error::new(
                    "invalid",
                    "the extension folder holds a link; links could reach outside it",
                ));
            }
            files += 1;
            if files > MAX_EXTENSION_FILES {
                return Err(Error::new("invalid", "the extension has too many files"));
            }
            if meta.is_dir() {
                private_dir(&target.join(&child))?;
                stack.push(child);
            } else if meta.is_file() {
                bytes += meta.len();
                if bytes > MAX_EXTENSION_BYTES {
                    return Err(Error::new("invalid", "the extension is too large"));
                }
                std::fs::copy(entry.path(), target.join(&child))
                    .map_err(|e| io("extension file", e))?;
            } else {
                return Err(Error::new("invalid", "the extension holds a special file"));
            }
        }
    }
    Ok(())
}

/// Checks a copied extension again from the private copy itself: no link anywhere, a manifest at its root.
fn verify_copy(copy: &Path) -> Result<(String, String, Vec<String>, Vec<String>)> {
    let mut stack = vec![copy.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(|e| io("extension copy", e))? {
            let entry = entry.map_err(|e| io("extension copy", e))?;
            let meta =
                std::fs::symlink_metadata(entry.path()).map_err(|e| io("extension copy", e))?;
            if is_link(&meta) {
                return Err(Error::new("invalid", "the extension copy holds a link"));
            }
            if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    let manifest = copy.join("manifest.json");
    let meta = std::fs::symlink_metadata(&manifest)
        .map_err(|_| Error::new("invalid", "the extension has no manifest.json"))?;
    if !meta.is_file() || meta.len() > MAX_MANIFEST_BYTES {
        return Err(Error::new(
            "invalid",
            "the extension's manifest.json is unusable",
        ));
    }
    let bytes = std::fs::read(&manifest).map_err(|e| io("extension manifest", e))?;
    read_manifest(&bytes)
}

impl Store {
    /// Opens (making it if needed) `<user_data>/preview-profiles`, reads the list and finishes what an earlier run
    /// left: a profile still `deleting`, a folder no listed profile owns, an extension copy never decided on.
    pub fn open(user_data: &Path) -> Result<Self> {
        if !user_data.is_absolute() {
            return Err(Error::new("invalid", "userData must be an absolute path"));
        }
        let root = user_data.join(ROOT);
        match std::fs::symlink_metadata(&root) {
            Ok(_) => real_child_dir(user_data, &root)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => private_dir(&root)?,
            Err(error) => return Err(io("Preview profiles", error)),
        }
        let (profiles, revoked, readable) = match std::fs::read(root.join(REGISTRY)) {
            Ok(bytes) => match parse_registry(&bytes) {
                Some((profiles, revoked)) => (profiles, revoked, true),
                None => (Vec::new(), Vec::new(), false),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Vec::new(), Vec::new(), true)
            }
            Err(error) => return Err(io("Preview profiles list", error)),
        };
        let mut store = Self {
            root,
            profiles,
            revoked,
        };
        // A list that cannot be read must not cost the folders it would have named.
        if readable {
            store.sweep();
        }
        Ok(store)
    }

    fn sweep(&mut self) {
        let mut changed = false;
        for id in self
            .profiles
            .iter()
            .filter(|profile| profile.deleting)
            .map(|profile| profile.id.clone())
            .collect::<Vec<_>>()
        {
            if remove_real_dir(&self.root, &self.root.join(&id)).is_ok() {
                self.profiles.retain(|profile| profile.id != id);
                self.revoked.retain(|(profile, _)| *profile != id);
                changed = true;
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == REGISTRY || (name.starts_with(REGISTRY) && name.ends_with(".tmp")) {
                    if name != REGISTRY {
                        let _ = std::fs::remove_file(entry.path());
                    }
                    continue;
                }
                if !self.profiles.iter().any(|profile| profile.id == name) {
                    let meta = std::fs::symlink_metadata(entry.path());
                    match meta {
                        Ok(meta) if meta.is_dir() && !is_link(&meta) => {
                            let _ = remove_real_dir(&self.root, &entry.path());
                        }
                        _ => {
                            let _ = std::fs::remove_file(entry.path());
                        }
                    }
                }
            }
        }
        for profile in &self.profiles {
            let extensions = self.root.join(&profile.id).join(EXTENSIONS);
            let Ok(entries) = std::fs::read_dir(&extensions) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let kept = profile.extensions.iter().any(|ext| ext.key == name);
                if !kept {
                    let _ = remove_real_dir(&extensions, &entry.path());
                }
            }
        }
        if changed {
            let _ = self.save();
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list(&self) -> &[Profile] {
        &self.profiles
    }

    pub fn get(&self, id: &str) -> Result<&Profile> {
        if !valid_id(id) {
            return Err(Error::new("invalid", "unknown Preview profile"));
        }
        self.profiles
            .iter()
            .find(|profile| profile.id == id && !profile.deleting)
            .ok_or_else(|| Error::new("invalid", "unknown Preview profile"))
    }

    fn get_mut(&mut self, id: &str) -> Result<&mut Profile> {
        self.get(id)?;
        Ok(self
            .profiles
            .iter_mut()
            .find(|profile| profile.id == id)
            .expect("checked profile"))
    }

    pub fn create(&mut self, name: &str) -> Result<Profile> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(Error::new(
                "invalid",
                format!("a Preview profile needs a name of 1 to {MAX_NAME} characters"),
            ));
        }
        if self.profiles.len() >= MAX_PROFILES {
            return Err(Error::new("invalid", "too many Preview profiles"));
        }
        if self.profiles.iter().any(|profile| profile.name == name) {
            return Err(Error::new(
                "invalid",
                "a Preview profile already has that name",
            ));
        }
        let id = loop {
            let id = new_id();
            if !self.root.join(&id).exists() {
                break id;
            }
        };
        let folder = self.root.join(&id);
        private_dir(&folder)?;
        let made = (|| {
            private_dir(&folder.join(BROWSER))?;
            private_dir(&folder.join(EXTENSIONS))?;
            let default = folder.join(BROWSER).join("Default");
            private_dir(&default)?;
            // No password, address or card is ever saved in a Preview profile, so none can be read back.
            let preferences = json!({
                "credentials_enable_service": false,
                "credentials_enable_autosignin": false,
                "profile": {"password_manager_enabled": false},
                "autofill": {"enabled": false, "profile_enabled": false, "credit_card_enabled": false},
            });
            std::fs::write(default.join("Preferences"), preferences.to_string())
                .map_err(|e| io("Preview profile preferences", e))
        })();
        if let Err(error) = made {
            let _ = remove_real_dir(&self.root, &folder);
            return Err(error);
        }
        let profile = Profile {
            id,
            name: name.to_owned(),
            created: now_ms(),
            deleting: false,
            extensions: Vec::new(),
        };
        self.profiles.push(profile.clone());
        if let Err(error) = self.save() {
            self.profiles.retain(|kept| kept.id != profile.id);
            let _ = remove_real_dir(&self.root, &folder);
            return Err(error);
        }
        Ok(profile)
    }

    /// The real user-data folder of profile `id`'s browser.
    pub fn browser_dir(&self, id: &str) -> Result<PathBuf> {
        self.get(id)?;
        let folder = self.root.join(id);
        real_child_dir(&self.root, &folder)?;
        let browser = folder.join(BROWSER);
        real_child_dir(&folder, &browser)?;
        Ok(browser)
    }

    /// Removes profile `id` and everything it kept. The caller has already ended its browser. Answers `Ok` only once
    /// the folder is gone; otherwise the profile stays listed as `deleting` and the error says why.
    pub fn delete(&mut self, id: &str) -> Result<()> {
        if !valid_id(id) || !self.profiles.iter().any(|profile| profile.id == id) {
            return Err(Error::new("invalid", "unknown Preview profile"));
        }
        let folder = self.root.join(id);
        match remove_real_dir(&self.root, &folder) {
            Ok(()) => {
                self.profiles.retain(|profile| profile.id != id);
                self.revoked.retain(|(profile, _)| profile != id);
                self.save()
            }
            Err(error) => {
                if let Some(profile) = self.profiles.iter_mut().find(|profile| profile.id == id) {
                    profile.deleting = true;
                }
                let _ = self.save();
                Err(error)
            }
        }
    }

    fn extensions_dir(&self, profile: &str) -> Result<PathBuf> {
        let folder = self.root.join(profile);
        real_child_dir(&self.root, &folder)?;
        let extensions = folder.join(EXTENSIONS);
        real_child_dir(&folder, &extensions)?;
        Ok(extensions)
    }

    /// Validates the unpacked extension the owner picked (`source`) and copies it into profile `profile`, where it
    /// waits for `commit_extension` (or `discard_extension`).
    pub fn stage_extension(&mut self, profile: &str, source: &Path) -> Result<Review> {
        if self.get(profile)?.extensions.len() >= MAX_EXTENSIONS {
            return Err(Error::new(
                "invalid",
                "too many extensions in this Preview profile",
            ));
        }
        if !source.is_absolute()
            || source
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
        {
            return Err(Error::new(
                "invalid",
                "an extension folder must be an absolute path without . or ..",
            ));
        }
        let meta = std::fs::symlink_metadata(source).map_err(|e| io("extension folder", e))?;
        if !meta.is_dir() || is_link(&meta) {
            return Err(Error::new(
                "invalid",
                "an extension must be a real folder, not a link",
            ));
        }
        let source = std::fs::canonicalize(source).map_err(|e| io("extension folder", e))?;
        // Compared on real paths: a linked prefix (macOS `/var` -> `/private/var`) or Windows' verbatim form never slips by.
        let root = std::fs::canonicalize(&self.root).map_err(|e| io("Preview profiles", e))?;
        if source.starts_with(&root) {
            return Err(Error::new(
                "invalid",
                "an extension cannot come from Momo's own Preview profiles",
            ));
        }
        let manifest = std::fs::symlink_metadata(source.join("manifest.json"))
            .map_err(|_| Error::new("invalid", "the folder has no manifest.json"))?;
        if !manifest.is_file() || is_link(&manifest) || manifest.len() > MAX_MANIFEST_BYTES {
            return Err(Error::new(
                "invalid",
                "the extension's manifest.json is unusable",
            ));
        }
        read_manifest(
            &std::fs::read(source.join("manifest.json"))
                .map_err(|e| io("extension manifest", e))?,
        )?;
        let extensions = self.extensions_dir(profile)?;
        let token = new_id();
        let staged = extensions.join(format!("{STAGING}{token}"));
        private_dir(&staged)?;
        let checked = copy_extension(&source, &staged).and_then(|()| verify_copy(&staged));
        match checked {
            Ok((name, version, permissions, dangerous)) => Ok(Review {
                token,
                profile: profile.to_owned(),
                name,
                version,
                permissions,
                dangerous,
            }),
            Err(error) => {
                let _ = remove_real_dir(&extensions, &staged);
                Err(error)
            }
        }
    }

    /// Keeps a staged extension: refused when it asks for a dangerous permission and `consent` is false. Answers the
    /// record and the folder the profile's browser loads it from.
    pub fn commit_extension(
        &mut self,
        profile: &str,
        token: &str,
        consent: bool,
    ) -> Result<(Extension, PathBuf)> {
        if !valid_id(token) {
            return Err(Error::new("invalid", "unknown extension review"));
        }
        self.get(profile)?;
        let extensions = self.extensions_dir(profile)?;
        let staged = extensions.join(format!("{STAGING}{token}"));
        real_child_dir(&extensions, &staged)
            .map_err(|_| Error::new("invalid", "unknown extension review"))?;
        let (name, version, permissions, dangerous) = verify_copy(&staged)?;
        if !dangerous.is_empty() && !consent {
            return Err(Error::new(
                "consent",
                "this extension asks for permissions that need your explicit consent",
            ));
        }
        if self.get(profile)?.extensions.len() >= MAX_EXTENSIONS {
            return Err(Error::new(
                "invalid",
                "too many extensions in this Preview profile",
            ));
        }
        let kept = extensions.join(token);
        std::fs::rename(&staged, &kept).map_err(|e| io("extension copy", e))?;
        let extension = Extension {
            key: token.to_owned(),
            id: None,
            name,
            version,
            permissions,
            dangerous,
        };
        self.get_mut(profile)?.extensions.push(extension.clone());
        if let Err(error) = self.save() {
            self.get_mut(profile)?
                .extensions
                .retain(|ext| ext.key != token);
            let _ = remove_real_dir(&extensions, &kept);
            return Err(error);
        }
        Ok((extension, kept))
    }

    pub fn discard_extension(&mut self, profile: &str, token: &str) -> Result<()> {
        if !valid_id(token) {
            return Err(Error::new("invalid", "unknown extension review"));
        }
        self.get(profile)?;
        let extensions = self.extensions_dir(profile)?;
        remove_real_dir(&extensions, &extensions.join(format!("{STAGING}{token}")))
    }

    /// Records Chromium's id for a loaded extension.
    pub fn loaded(&mut self, profile: &str, key: &str, id: &str) -> Result<()> {
        let extension = self
            .get_mut(profile)?
            .extensions
            .iter_mut()
            .find(|ext| ext.key == key)
            .ok_or_else(|| Error::new("invalid", "unknown extension"))?;
        if extension.id.as_deref() == Some(id) {
            return Ok(());
        }
        extension.id = Some(id.to_owned());
        self.save()
    }

    /// Removes an extension's record and its copy. Answers its Chromium id (to uninstall from a running browser).
    /// `running` false keeps the id so the profile's next browser uninstalls it before any page opens.
    pub fn revoke_extension(
        &mut self,
        profile: &str,
        key: &str,
        running: bool,
    ) -> Result<Option<String>> {
        if !valid_id(key) {
            return Err(Error::new("invalid", "unknown extension"));
        }
        let extensions = self.extensions_dir(profile)?;
        let position = self
            .get(profile)?
            .extensions
            .iter()
            .position(|ext| ext.key == key)
            .ok_or_else(|| Error::new("invalid", "unknown extension"))?;
        remove_real_dir(&extensions, &extensions.join(key))?;
        let removed = self.get_mut(profile)?.extensions.remove(position);
        if let (false, Some(id)) = (running, &removed.id) {
            self.revoked.push((profile.to_owned(), id.clone()));
        }
        self.save()?;
        Ok(removed.id)
    }

    /// The kept extensions of `profile` with the folders its browser loads them from.
    pub fn extension_dirs(&self, profile: &str) -> Result<Vec<(String, PathBuf)>> {
        let extensions = self.extensions_dir(profile)?;
        self.get(profile)?
            .extensions
            .iter()
            .map(|ext| {
                let path = extensions.join(&ext.key);
                real_child_dir(&extensions, &path)?;
                Ok((ext.key.clone(), path))
            })
            .collect()
    }

    /// Chromium ids revoked while `profile`'s browser was down; the caller uninstalls them, then `forget_revoked`.
    pub fn revoked(&self, profile: &str) -> Vec<String> {
        self.revoked
            .iter()
            .filter(|(owner, _)| owner == profile)
            .map(|(_, id)| id.clone())
            .collect()
    }

    pub fn forget_revoked(&mut self, profile: &str) -> Result<()> {
        let before = self.revoked.len();
        self.revoked.retain(|(owner, _)| owner != profile);
        if before == self.revoked.len() {
            return Ok(());
        }
        self.save()
    }

    fn save(&self) -> Result<()> {
        let profiles: Vec<Value> = self
            .profiles
            .iter()
            .map(|profile| {
                json!({
                    "id": profile.id,
                    "name": profile.name,
                    "created": profile.created,
                    "deleting": profile.deleting,
                    "extensions": profile.extensions.iter().map(|ext| json!({
                        "key": ext.key,
                        "id": ext.id,
                        "name": ext.name,
                        "version": ext.version,
                        "permissions": ext.permissions,
                        "dangerous": ext.dangerous,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let revoked: Vec<Value> = self
            .revoked
            .iter()
            .map(|(profile, id)| json!({"profile": profile, "id": id}))
            .collect();
        let body = json!({"version": 1, "profiles": profiles, "revoked": revoked}).to_string();
        let file = self.root.join(REGISTRY);
        let temp = self.root.join(format!("{REGISTRY}.{}.tmp", new_id()));
        let written = (|| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut out = options.open(&temp)?;
            out.write_all(body.as_bytes())?;
            out.sync_all()?;
            drop(out);
            std::fs::rename(&temp, &file)
        })();
        if let Err(error) = written {
            let _ = std::fs::remove_file(&temp);
            return Err(io("Preview profiles list", error));
        }
        Ok(())
    }
}

/// (profile id, Chromium extension id) pairs revoked while their browser was down.
type Revoked = Vec<(String, String)>;

fn parse_registry(bytes: &[u8]) -> Option<(Vec<Profile>, Revoked)> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let mut profiles = Vec::new();
    for item in value["profiles"].as_array()? {
        let id = item["id"].as_str()?;
        if !valid_id(id) {
            return None;
        }
        let mut extensions = Vec::new();
        for ext in item["extensions"].as_array().cloned().unwrap_or_default() {
            let key = ext["key"].as_str()?;
            if !valid_id(key) {
                return None;
            }
            extensions.push(Extension {
                key: key.to_owned(),
                id: ext["id"].as_str().map(str::to_owned),
                name: ext["name"].as_str()?.to_owned(),
                version: ext["version"].as_str()?.to_owned(),
                permissions: strings(&ext["permissions"]),
                dangerous: strings(&ext["dangerous"]),
            });
        }
        profiles.push(Profile {
            id: id.to_owned(),
            name: item["name"].as_str()?.to_owned(),
            created: item["created"].as_u64().unwrap_or(0),
            deleting: item["deleting"].as_bool().unwrap_or(false),
            extensions,
        });
    }
    let mut revoked = Vec::new();
    for item in value["revoked"].as_array().cloned().unwrap_or_default() {
        let profile = item["profile"].as_str()?;
        let id = item["id"].as_str()?;
        if valid_id(profile) {
            revoked.push((profile.to_owned(), id.to_owned()));
        }
    }
    Some((profiles, revoked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-profiles-{name}-{}", new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn extension(dir: &Path, manifest: &str) -> PathBuf {
        std::fs::create_dir_all(dir.join("js")).unwrap();
        std::fs::write(dir.join("manifest.json"), manifest).unwrap();
        std::fs::write(dir.join("js").join("content.js"), "console.log(1)").unwrap();
        dir.to_path_buf()
    }

    const PLAIN: &str =
        r#"{"manifest_version":3,"name":"Plain","version":"1.2.3","permissions":["storage"]}"#;
    const BROAD: &str = r#"{"manifest_version":3,"name":"Broad","version":"1.0","permissions":["cookies"],"host_permissions":["<all_urls>"],"content_scripts":[{"matches":["https://*/*"],"js":["js/content.js"]}]}"#;

    #[test]
    fn ids_and_partitions_never_name_a_path() {
        let id = new_id();
        assert!(valid_id(&id));
        assert_ne!(id, new_id());
        for bad in [
            "",
            "..",
            "../aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "C:\\aaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(!valid_id(bad), "{bad}");
        }
        assert_eq!(profile_of(&partition(&id)), Some(id.as_str()));
        assert_eq!(profile_of("preview-1"), None);
        assert_eq!(profile_of("preview-profile-../x"), None);
        assert_eq!(profile_of("persist:preview-profile-x"), None);
    }

    #[test]
    fn two_profiles_get_separate_private_folders() {
        let data = scratch("two");
        let mut store = Store::open(&data).unwrap();
        let one = store.create("Work").unwrap();
        let two = store.create("Personal").unwrap();
        let first = store.browser_dir(&one.id).unwrap();
        let second = store.browser_dir(&two.id).unwrap();
        assert_ne!(first, second);
        assert!(!first.starts_with(&second) && !second.starts_with(&first));
        assert!(first.starts_with(data.join(ROOT)) && second.starts_with(data.join(ROOT)));
        assert!(first.join("Default").join("Preferences").is_file());
        assert!(store.create("Work").is_err(), "names stay distinct");
        assert!(store.create("   ").is_err());
        assert!(store.create(&"x".repeat(MAX_NAME + 1)).is_err());
        let reopened = Store::open(&data).unwrap();
        assert_eq!(reopened.list().len(), 2);
        assert!(reopened.browser_dir("../escape").is_err());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn deleting_a_profile_removes_its_folder_for_good() {
        let data = scratch("delete");
        let mut store = Store::open(&data).unwrap();
        let kept = store.create("Kept").unwrap();
        let gone = store.create("Gone").unwrap();
        let browser = store.browser_dir(&gone.id).unwrap();
        std::fs::create_dir_all(browser.join("Default").join("Network")).unwrap();
        std::fs::write(
            browser.join("Default").join("Network").join("Cookies"),
            b"jar",
        )
        .unwrap();
        store.delete(&gone.id).unwrap();
        assert!(!data.join(ROOT).join(&gone.id).exists());
        assert!(store.get(&gone.id).is_err());
        // Nothing of it is kept anywhere else under the root: no archive, no backup.
        let names: Vec<String> = std::fs::read_dir(data.join(ROOT))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        let mut expected = vec![kept.id.clone(), REGISTRY.to_owned()];
        expected.sort();
        let mut names = names;
        names.sort();
        assert_eq!(names, expected);
        assert!(store.browser_dir(&kept.id).is_ok());
        let reopened = Store::open(&data).unwrap();
        assert_eq!(reopened.list().len(), 1);
        assert!(store.delete(&gone.id).is_err());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn opening_removes_folders_no_profile_owns_and_undecided_copies() {
        let data = scratch("sweep");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        let stray = data.join(ROOT).join(new_id());
        std::fs::create_dir_all(stray.join("browser")).unwrap();
        let source = extension(&data.join("ext"), PLAIN);
        let review = store.stage_extension(&profile.id, &source).unwrap();
        let staged = data
            .join(ROOT)
            .join(&profile.id)
            .join(EXTENSIONS)
            .join(format!("{STAGING}{}", review.token));
        assert!(staged.is_dir());
        drop(store);
        let store = Store::open(&data).unwrap();
        assert!(!stray.exists());
        assert!(!staged.exists());
        assert_eq!(store.list().len(), 1);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn an_unreadable_list_never_costs_the_folders() {
        let data = scratch("corrupt");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        std::fs::write(data.join(ROOT).join(REGISTRY), b"{not json").unwrap();
        let store = Store::open(&data).unwrap();
        assert!(store.list().is_empty());
        assert!(data.join(ROOT).join(&profile.id).is_dir());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn an_extension_is_copied_checked_and_revoked() {
        let data = scratch("ext");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        let other = store.create("Two").unwrap();
        let source = extension(&data.join("plain"), PLAIN);
        let review = store.stage_extension(&profile.id, &source).unwrap();
        assert_eq!(review.name, "Plain");
        assert_eq!(review.permissions, vec!["storage".to_string()]);
        assert!(review.dangerous.is_empty());
        let (record, folder) = store
            .commit_extension(&profile.id, &review.token, false)
            .unwrap();
        assert!(folder.join("js").join("content.js").is_file());
        assert!(folder.starts_with(data.join(ROOT).join(&profile.id)));
        // Scoped to its own profile only.
        assert!(store.get(&other.id).unwrap().extensions.is_empty());
        assert_eq!(store.extension_dirs(&profile.id).unwrap().len(), 1);
        store
            .loaded(&profile.id, &record.key, "abcdefghijklmnopabcdefghijklmnop")
            .unwrap();
        let id = store
            .revoke_extension(&profile.id, &record.key, true)
            .unwrap();
        assert_eq!(id.as_deref(), Some("abcdefghijklmnopabcdefghijklmnop"));
        assert!(!folder.exists());
        assert!(store.get(&profile.id).unwrap().extensions.is_empty());
        assert!(store.revoked(&profile.id).is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn a_revoke_while_the_browser_is_down_is_remembered() {
        let data = scratch("revoked");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        let source = extension(&data.join("plain"), PLAIN);
        let review = store.stage_extension(&profile.id, &source).unwrap();
        let (record, _) = store
            .commit_extension(&profile.id, &review.token, false)
            .unwrap();
        store
            .loaded(&profile.id, &record.key, "chromium-id")
            .unwrap();
        store
            .revoke_extension(&profile.id, &record.key, false)
            .unwrap();
        let reopened = Store::open(&data).unwrap();
        assert_eq!(
            reopened.revoked(&profile.id),
            vec!["chromium-id".to_string()]
        );
        let mut reopened = reopened;
        reopened.forget_revoked(&profile.id).unwrap();
        assert!(Store::open(&data).unwrap().revoked(&profile.id).is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn dangerous_permissions_need_explicit_consent() {
        let data = scratch("consent");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        let source = extension(&data.join("broad"), BROAD);
        let review = store.stage_extension(&profile.id, &source).unwrap();
        assert_eq!(
            review.dangerous,
            vec![
                "<all_urls>".to_string(),
                "cookies".into(),
                "https://*/*".into()
            ]
        );
        let refused = store
            .commit_extension(&profile.id, &review.token, false)
            .unwrap_err();
        assert_eq!(refused.code, "consent");
        assert!(store.get(&profile.id).unwrap().extensions.is_empty());
        store
            .commit_extension(&profile.id, &review.token, true)
            .unwrap();
        assert_eq!(store.get(&profile.id).unwrap().extensions.len(), 1);
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn malformed_manifests_and_paths_are_refused() {
        let data = scratch("bad");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        for manifest in [
            "{",
            "[]",
            r#"{"manifest_version":1,"name":"x","version":"1"}"#,
            r#"{"manifest_version":3,"name":"","version":"1"}"#,
            r#"{"manifest_version":3,"name":"x","version":"1.0.0.0.0"}"#,
            r#"{"manifest_version":3,"name":"x","version":"01"}"#,
            r#"{"manifest_version":3,"name":"x","version":"1","permissions":"tabs"}"#,
        ] {
            let source = extension(&data.join(new_id()), manifest);
            assert!(
                store.stage_extension(&profile.id, &source).is_err(),
                "{manifest}"
            );
        }
        let empty = data.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(store.stage_extension(&profile.id, &empty).is_err());
        assert!(
            store
                .stage_extension(&profile.id, Path::new("relative"))
                .is_err()
        );
        // The root itself is held to its real path (macOS temp dirs are links; Windows canonical paths are verbatim).
        let inside = extension(&data.join(ROOT).join("inside"), PLAIN);
        let refused = store.stage_extension(&profile.id, &inside).unwrap_err();
        assert!(
            refused.message.contains("own Preview profiles"),
            "{}",
            refused.message
        );
        let _ = std::fs::remove_dir_all(&inside);
        let source = extension(&data.join("dots"), PLAIN);
        let dotted = source.join("..").join("dots");
        assert!(store.stage_extension(&profile.id, &dotted).is_err());
        assert!(store.stage_extension("../x", &source).is_err());
        assert!(store.commit_extension(&profile.id, "..", true).is_err());
        // Nothing half-made stays behind.
        let staged: Vec<_> = std::fs::read_dir(data.join(ROOT).join(&profile.id).join(EXTENSIONS))
            .unwrap()
            .collect();
        assert!(staged.is_empty());
        let _ = std::fs::remove_dir_all(&data);
    }

    /// A link inside the picked folder could reach any file; the folder itself as a link could point anywhere. Making
    /// a link needs a privilege some Windows accounts lack, so a host that cannot make one skips that half.
    #[test]
    fn links_in_or_as_an_extension_are_refused() {
        let data = scratch("links");
        let mut store = Store::open(&data).unwrap();
        let profile = store.create("One").unwrap();
        let outside = data.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
        let source = extension(&data.join("linked"), PLAIN);
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, source.join("escape")).is_ok();
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside, source.join("escape")).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(source.join("escape"))
                .arg(&outside)
                .output()
                .is_ok_and(|out| out.status.success());
        if made {
            let refused = store.stage_extension(&profile.id, &source).unwrap_err();
            assert!(refused.message.contains("link"), "{}", refused.message);
            let link = data.join("as-link");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            #[cfg(windows)]
            let _ = std::os::windows::fs::symlink_dir(&outside, &link).is_ok()
                || std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(&link)
                    .arg(&outside)
                    .output()
                    .is_ok_and(|out| out.status.success());
            assert!(store.stage_extension(&profile.id, &link).is_err());
            // A profile root that is a link is refused outright.
            let linked_data = scratch("linked-root");
            let target = scratch("linked-target");
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, linked_data.join(ROOT)).unwrap();
            #[cfg(windows)]
            let _ = std::os::windows::fs::symlink_dir(&target, linked_data.join(ROOT)).is_ok()
                || std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(linked_data.join(ROOT))
                    .arg(&target)
                    .output()
                    .is_ok_and(|out| out.status.success());
            assert!(Store::open(&linked_data).is_err());
            assert!(outside.join("secret.txt").is_file());
            let _ = std::fs::remove_dir_all(&linked_data);
            let _ = std::fs::remove_dir_all(&target);
        }
        let _ = std::fs::remove_dir_all(&data);
    }
}
