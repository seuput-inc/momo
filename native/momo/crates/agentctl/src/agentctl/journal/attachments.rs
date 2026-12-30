//! What `momo_session_send`, `momo_report` and `momo_session_answer` carry besides text (the owner's call,
//! 13 Nov 2026: a screenshot a person pasted into one session reached another only as a retyped description). An
//! attachment is `{path}` (a file on the computer the CALLER's omp runs on) or `{image: n}` (the n-th newest picture of
//! the caller's own conversation); the caller's omp reads it (`agent_control_attachment`).
//!
//! A picture of a type models read goes inline (stock `prompt.images`, an image block of a report's custom message);
//! any other file lands on the RECEIVER's computer and the text names its path there. At most
//! `InlineMedia::TURN_LIMIT.bytes` of pictures go inline per message, the rest land as files.
//!
//! The outboxes re-deliver a message after a relaunch, so what it carried is kept by content address
//! (`AttachmentStore`, `<userData>/agent-attachments/<sha256>`, 0600) and the entries keep only references. The store
//! also keeps readable full reports while a receiving journal or open item refers to them.
//! A record of attachments that cannot be read is `Attached::Corrupt`, never "none":
//! the message would go without what it carries.

use crate::agent::attachments::InlineMedia;
use crate::relock::Relock;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::{Clock, js_number, object, string, system_clock};

/// The most one attachment may weigh (its base64 is one frame inside the link's 16 MiB).
pub const ATTACHMENT_MAX_BYTES: usize = 10 * 1024 * 1024;
/// A stored attachment no outbox entry names is kept this long (an entry being made is not in any outbox yet).
pub const ATTACHMENT_SWEEP_GRACE_MS: f64 = 60.0 * 60_000.0;
/// An upload folder file is deleted after 24 hours (`UPLOAD_TTL_MS`).
pub const UPLOAD_TTL_MS: f64 = 24.0 * 60.0 * 60_000.0;
/// A path an upload is reused for this long: shorter than the store's lifetime, so the file is still there.
pub const LANDED_FRESH_MS: f64 = UPLOAD_TTL_MS - 60.0 * 60_000.0;

const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// The pictures a model reads inline.
pub fn is_image_type(mime: &str) -> bool {
    IMAGE_TYPES.contains(&mime)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttachmentRef {
    pub sha256: String,
    pub name: String,
    pub mime_type: String,
    pub size: u64,
}

/// A file landed on the receiver's computer: its path there, and when (an upload is deleted after 24 hours).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LandedFile {
    pub file: AttachmentRef,
    pub path: String,
    pub landed_at: f64,
    /// A folder or a large file instead: Momo holds no bytes of it and never deletes the receiver's copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Folder>,
}

/// What another session handed over whole (`service/attach.rs`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    /// A copy on the receiver's computer. Otherwise both sessions share that computer and the sender's own path.
    pub copied: bool,
    /// How much of the selection stayed with the sender, by count. Never a name.
    pub left_out: Option<String>,
}

/// What the receiver's file listing calls a folder.
pub const FOLDER_TYPE: &str = "inode/directory";

/// What a stored message carries: the pictures by reference, and the files as landed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AttachedSet {
    pub images: Vec<AttachmentRef>,
    pub files: Vec<LandedFile>,
}

/// An outbox entry's `attachments` as read from its file.
#[derive(Debug, Clone, PartialEq)]
pub enum Attached {
    None,
    Set(AttachedSet),
    /// A record is there and cannot be read.
    Corrupt,
}

impl AttachedSet {
    /// A report keeps the same ordered pictures and files across uploads.
    pub(crate) fn identity(&self) -> (&[AttachmentRef], Vec<&AttachmentRef>) {
        (
            &self.images,
            self.files.iter().map(|landed| &landed.file).collect(),
        )
    }

    pub fn count(&self) -> usize {
        self.images.len() + self.files.len()
    }

    pub fn shas(&self) -> impl Iterator<Item = &str> {
        self.images
            .iter()
            .map(|image| image.sha256.as_str())
            .chain(self.files.iter().map(|file| file.file.sha256.as_str()))
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert(
            "images".into(),
            Value::Array(self.images.iter().map(AttachmentRef::to_json).collect()),
        );
        map.insert(
            "files".into(),
            Value::Array(self.files.iter().map(LandedFile::to_json).collect()),
        );
        Value::Object(map)
    }

    /// The lines of a text that name the files landed for its receiver.
    pub fn attached_lines(&self) -> Vec<String> {
        let left_out = self
            .files
            .iter()
            .filter_map(|file| file.folder.as_ref()?.left_out.as_deref());
        self.files
            .iter()
            .map(|file| format!("Attached: {}", file.path))
            .chain(left_out.map(|left| format!("Left out by the sender: {left}")))
            .collect()
    }

    /// What the sender is told was attached: `attached: 2 (1 image inline, 1 file at /path)`.
    pub fn summary(&self) -> String {
        let count = self.count();
        if count == 0 {
            return String::new();
        }
        let mut parts = Vec::new();
        if !self.images.is_empty() {
            let n = self.images.len();
            parts.push(format!("{n} image{} inline", if n == 1 { "" } else { "s" }));
        }
        for (kind, folders) in [("file", false), ("folder", true)] {
            let paths: Vec<&str> = self
                .files
                .iter()
                .filter(|file| (file.file.mime_type == FOLDER_TYPE) == folders)
                .map(|file| file.path.as_str())
                .collect();
            if !paths.is_empty() {
                parts.push(format!(
                    "{} {kind}{} at {}",
                    paths.len(),
                    if paths.len() == 1 { "" } else { "s" },
                    paths.join(", ")
                ));
            }
        }
        format!("attached: {count} ({})", parts.join(", "))
    }
}

/// `text` followed by one `Attached:` line per landed file.
pub fn with_attached(text: &str, set: &AttachedSet) -> String {
    if set.files.is_empty() {
        return text.to_owned();
    }
    format!("{text}\n\n{}", set.attached_lines().join("\n"))
}

/// What identifies a set of attachments: their SHA-256s, sorted and unique.
pub fn shas_sig<'a>(shas: impl IntoIterator<Item = &'a str>) -> String {
    let mut all: Vec<&str> = shas.into_iter().collect();
    all.sort_unstable();
    all.dedup();
    all.join(",")
}

pub fn attached_sig(set: Option<&AttachedSet>) -> String {
    shas_sig(set.into_iter().flat_map(AttachedSet::shas))
}

impl AttachmentRef {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("sha256".into(), self.sha256.clone().into());
        map.insert("name".into(), self.name.clone().into());
        map.insert("mimeType".into(), self.mime_type.clone().into());
        map.insert("size".into(), js_number(self.size as f64));
        Value::Object(map)
    }
}

impl LandedFile {
    /// Whether the receiver's copy is surely still there: an upload goes after a day, a folder never.
    pub fn fresh(&self, now: f64) -> bool {
        self.folder.is_some() || LandedCache::fresh(self.landed_at, now)
    }

    pub fn to_json(&self) -> Value {
        let Value::Object(mut map) = self.file.to_json() else {
            unreachable!("a ref is an object")
        };
        map.insert("path".into(), self.path.clone().into());
        map.insert("landedAt".into(), js_number(self.landed_at));
        if let Some(folder) = &self.folder {
            let mut one = Map::new();
            one.insert("copied".into(), folder.copied.into());
            if let Some(left) = &folder.left_out {
                one.insert("leftOut".into(), left.clone().into());
            }
            map.insert("folder".into(), Value::Object(one));
        }
        Value::Object(map)
    }
}

fn is_sha(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn chars_between(text: &str, min: usize, max: usize) -> bool {
    let n = text.encode_utf16().count();
    n >= min && n <= max
}

fn read_ref(value: &Value) -> Option<AttachmentRef> {
    let fields = object(value)?;
    let sha256 = string(fields, "sha256").filter(|sha| is_sha(sha))?;
    let name = string(fields, "name").filter(|name| chars_between(name, 1, 1000))?;
    let mime_type = string(fields, "mimeType").filter(|mime| chars_between(mime, 1, 200))?;
    let size = fields
        .get("size")?
        .as_f64()
        .filter(|n| n.fract() == 0.0 && *n >= 0.0)?;
    Some(AttachmentRef {
        sha256: sha256.to_owned(),
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        size: size as u64,
    })
}

fn read_landed(value: &Value) -> Option<LandedFile> {
    let file = read_ref(value)?;
    let fields = object(value)?;
    let path = string(fields, "path").filter(|path| chars_between(path, 1, 4096))?;
    let landed_at = fields.get("landedAt")?.as_f64()?;
    let folder = match fields.get("folder") {
        None => None,
        Some(folder) => {
            let folder = object(folder)?;
            Some(Folder {
                copied: folder.get("copied")?.as_bool()?,
                left_out: match folder.get("leftOut") {
                    None => None,
                    Some(left) => Some(left.as_str()?.to_owned()),
                },
            })
        }
    };
    Some(LandedFile {
        file,
        path: path.to_owned(),
        landed_at,
        folder,
    })
}

/// An outbox entry's `attachments` field: absent or empty is none; a record that does not read is `Corrupt`.
pub fn read_attached(value: Option<&Value>) -> Attached {
    let Some(value) = value else {
        return Attached::None;
    };
    let Some(fields) = object(value) else {
        return Attached::Corrupt;
    };
    let list = |key: &str| -> Option<Vec<Value>> {
        match fields.get(key) {
            None => Some(Vec::new()),
            Some(Value::Array(items)) => Some(items.clone()),
            Some(_) => None,
        }
    };
    let (Some(images), Some(files)) = (list("images"), list("files")) else {
        return Attached::Corrupt;
    };
    let images: Option<Vec<AttachmentRef>> = images.iter().map(read_ref).collect();
    let files: Option<Vec<LandedFile>> = files.iter().map(read_landed).collect();
    match (images, files) {
        (Some(images), Some(files)) if images.is_empty() && files.is_empty() => Attached::None,
        (Some(images), Some(files)) => Attached::Set(AttachedSet { images, files }),
        _ => Attached::Corrupt,
    }
}

/// One attachment as read: its reference and bytes.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub file: AttachmentRef,
    pub bytes: Arc<Vec<u8>>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    crate::hex(&Sha256::digest(bytes))
}

/// The same bytes twice are one attachment (the first one's name).
pub fn dedupe_by_sha(list: Vec<Resolved>) -> Vec<Resolved> {
    let mut seen = HashSet::new();
    list.into_iter()
        .filter(|item| seen.insert(item.file.sha256.clone()))
        .collect()
}

/// Report pictures also share a count limit. Ordinary sends keep their existing byte budget.
/// A receiver outside Momo has no inline channel.
pub enum Inline {
    None,
    Report,
    Send,
}

pub fn plan(resolved: Vec<Resolved>, inline: Inline) -> (Vec<Resolved>, Vec<Resolved>) {
    let mut limit = InlineMedia::TURN_LIMIT;
    limit.count = match inline {
        Inline::None => 0,
        Inline::Report => limit.count,
        Inline::Send => usize::MAX,
    };
    let mut used = InlineMedia::default();
    resolved.into_iter().partition(|item| {
        is_image_type(&item.file.mime_type) && used.admit(item.bytes.len() as u64, limit)
    })
}

/// One picture's bytes as stock's `ImageContent`.
pub fn image_block(file: &AttachmentRef, bytes: &[u8]) -> Value {
    use base64::Engine;
    json!({
        "type": "image",
        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        "mimeType": file.mime_type,
    })
}

/// `text` replaced by each moved path's new one.
pub fn move_paths(text: &str, moved: &[(String, String)]) -> String {
    moved
        .iter()
        .fold(text.to_owned(), |text, (from, to)| text.replace(from, to))
}

/// `value` (JSON data) with every moved path replaced in each string it holds.
pub fn move_paths_deep(value: &Value, moved: &[(String, String)]) -> Value {
    match value {
        Value::String(text) => Value::String(move_paths(text, moved)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| move_paths_deep(v, moved)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), move_paths_deep(item, moved)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// What keeps a stored message from being delivered with what it promised: a damaged record of its attachments,
/// bytes the store no longer holds, a file that cannot be put on the receiver's computer again. The text alone never
/// goes instead: the entry stays queued and the sender is told what is gone.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem(pub String);

/// The bytes held in memory by their SHA-256, and when each was kept.
type Held = HashMap<String, (Arc<Vec<u8>>, f64)>;

// The receiving lane and the sweeper have separate store instances. Don't let
// a sweep that saw an old copy unlink a freshly published copy of the same bytes.
static REPORTS: Mutex<()> = Mutex::new(());

// A bounded file-name component even for legacy ids. The journal stem can be 128 bytes.
const REPORT_KEY_LEN: usize = 32;

pub(crate) fn report_key(id: &str) -> String {
    sha256_hex(id.as_bytes())[..REPORT_KEY_LEN].to_owned()
}

pub(super) fn report_reference<'a>(
    dir: &std::path::Path,
    name: &'a str,
) -> Option<(&'a str, &'a str, PathBuf)> {
    let (sha, tail) = name.strip_prefix("report.")?.split_once('.')?;
    let (key, owner) = tail.split_once('.')?;
    if !is_sha(sha) || key.len() != REPORT_KEY_LEN || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let root = dir.parent()?.join("agent-journals");
    let reference = if is_sha(owner) {
        root.join("reports").join(owner)
    } else {
        crate::agent::journal::validate_journal_id(owner.strip_suffix(".jsonl")?).ok()?;
        root.join(owner)
    };
    Some((sha, key, reference))
}

/// Content-addressed bytes of what stored messages carry: in a folder (0600), or in memory without one.
pub struct AttachmentStore {
    dir: Option<PathBuf>,
    now: Clock,
    memory: Mutex<Held>,
}

impl AttachmentStore {
    pub fn new(dir: Option<PathBuf>) -> AttachmentStore {
        AttachmentStore::with_clock(dir, system_clock())
    }

    pub fn with_clock(dir: Option<PathBuf>, now: Clock) -> AttachmentStore {
        AttachmentStore {
            dir,
            now,
            memory: Mutex::new(HashMap::new()),
        }
    }

    fn memory(&self) -> std::sync::MutexGuard<'_, Held> {
        self.memory.relock()
    }

    /// Keep `bytes`; resolves once they can be read back. The same bytes are one file.
    pub async fn put(self: &Arc<Self>, bytes: Arc<Vec<u8>>) -> Result<String, String> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.put_now(&bytes))
            .await
            .map_err(|error| error.to_string())?
    }

    pub fn put_now(&self, bytes: &Arc<Vec<u8>>) -> Result<String, String> {
        let sha = sha256_hex(bytes);
        match &self.dir {
            None => {
                let at = (self.now)();
                self.memory().insert(sha.clone(), (bytes.clone(), at));
            }
            Some(dir) => {
                crate::disk::tree::write_atomic_if(
                    &dir.join(&sha),
                    bytes,
                    Some(0o600),
                    0o700,
                    &|| true,
                )
                .map_err(|fault| fault.message)?;
            }
        }
        Ok(sha)
    }

    /// Publish a separate zero-byte reference per owner. The journal's shared
    /// report survives a CLI id change and goes away with its last journal.
    pub(crate) fn put_report(
        &self,
        text: &str,
        id: &str,
        journal: &str,
        digest: Option<&str>,
    ) -> Result<PathBuf, String> {
        let dir = self.dir.as_ref().ok_or("No attachment directory")?;
        let owner = match digest {
            Some(sha) if is_sha(sha) => sha.to_owned(),
            Some(_) => return Err("Invalid report digest".into()),
            None => format!(
                "{}.jsonl",
                crate::agent::journal::validate_journal_id(journal).map_err(|e| e.to_string())?
            ),
        };
        let _guard = REPORTS.relock();
        let sha = self.put_now(&Arc::new(text.as_bytes().to_vec()))?;
        let marker = dir.join(format!("report.{sha}.{}.{owner}", report_key(id)));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        if let Err(err) = options.open(&marker)
            && !(err.kind() == std::io::ErrorKind::AlreadyExists
                && marker
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == 0))
        {
            return Err(err.to_string());
        }
        Ok(dir.join(sha))
    }

    /// The bytes named by `sha256`; None when gone or when what is stored does not hash to its name.
    pub async fn get(self: &Arc<Self>, sha256: &str) -> Option<Arc<Vec<u8>>> {
        let store = self.clone();
        let sha256 = sha256.to_owned();
        tokio::task::spawn_blocking(move || store.get_now(&sha256))
            .await
            .ok()
            .flatten()
    }

    pub fn get_now(&self, sha256: &str) -> Option<Arc<Vec<u8>>> {
        if !is_sha(sha256) {
            return None;
        }
        let bytes = match &self.dir {
            Some(dir) => Arc::new(std::fs::read(dir.join(sha256)).ok()?),
            None => self.memory().get(sha256)?.0.clone(),
        };
        (sha256_hex(&bytes) == sha256).then_some(bytes)
    }

    /// Delete what `keep` does not name and is older than the grace; returns how many went.
    pub fn sweep(&self, keep: &HashSet<String>) -> usize {
        self.sweep_with_reports(keep, &HashSet::new())
    }

    pub(crate) fn sweep_with_reports(
        &self,
        keep: &HashSet<String>,
        reports: &HashSet<String>,
    ) -> usize {
        let oldest = (self.now)() - ATTACHMENT_SWEEP_GRACE_MS;
        let mut removed = 0;
        let Some(dir) = &self.dir else {
            self.memory().retain(|sha, (_, at)| {
                let drop = !keep.contains(sha) && *at < oldest;
                removed += usize::from(drop);
                !drop
            });
            return removed;
        };
        let _guard = REPORTS.relock();
        let Ok(names) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut retained = HashSet::new();
        let mut candidates = vec![];
        for entry in names {
            let Ok(entry) = entry else { return 0 };
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((sha, key, reference)) = report_reference(dir, &name) {
                if reports.contains(key) || reference.try_exists().unwrap_or(true) {
                    retained.insert(sha.to_owned());
                } else if entry.metadata().is_ok_and(|m| m.is_file() && m.len() == 0) {
                    let _ = std::fs::remove_file(entry.path());
                }
                continue;
            }
            if !is_sha(&name) || keep.contains(&name) {
                continue;
            }
            candidates.push((name, entry));
        }
        for (name, entry) in candidates {
            if retained.contains(&name) {
                continue;
            }
            let young = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .is_none_or(|age| age.as_millis() as f64 >= oldest);
            if young {
                continue;
            }
            if std::fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

/// The paths files landed at on each computer today, so the same bytes are put there once.
#[derive(Default)]
pub struct LandedCache {
    paths: Mutex<HashMap<String, (String, f64)>>,
}

impl LandedCache {
    fn paths(&self) -> std::sync::MutexGuard<'_, HashMap<String, (String, f64)>> {
        self.paths.relock()
    }

    /// Whether a file landed at `landed_at` is still in the store at `now`.
    pub fn fresh(landed_at: f64, now: f64) -> bool {
        now - landed_at < LANDED_FRESH_MS
    }

    pub fn get(&self, device: Option<&str>, sha: &str, now: f64) -> Option<(String, f64)> {
        let key = format!("{}\n{sha}", device.unwrap_or(""));
        let mut paths = self.paths();
        let (path, at) = paths.get(&key)?.clone();
        if !Self::fresh(at, now) {
            paths.remove(&key);
            return None;
        }
        Some((path, at))
    }

    pub fn set(&self, device: Option<&str>, sha: &str, path: &str, now: f64) {
        let mut paths = self.paths();
        paths.retain(|_, (_, at)| Self::fresh(*at, now));
        paths.insert(
            format!("{}\n{sha}", device.unwrap_or("")),
            (path.to_owned(), now),
        );
    }
}
