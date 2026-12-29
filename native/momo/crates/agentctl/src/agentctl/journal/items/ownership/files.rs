//! Only dereference content addresses. Never open a peer's landed path or
//! follow a file link in an item, report or chat message.
use std::fs;
use std::io::Read;

use super::{BTreeMap, BTreeSet, Deserialize, Path, Serialize, Snapshot, invalid, io};
use crate::agentctl::journal::attachments::{ATTACHMENT_MAX_BYTES, report_key, report_reference};
use crate::fs::{
    disk, picture,
    workspace::{IMAGE_REFERENCE, IMAGE_SNAPSHOTS, image_digest},
};
use base64::{Engine, engine::general_purpose::STANDARD};

const TOTAL: usize = 32 * 1024 * 1024;
const ATTACHMENTS: &str = "agent-attachments";

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Files {
    images: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    reports: BTreeSet<(String, String)>,
}

fn directory(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() && !disk::linked(&m) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(invalid()),
    }
}

fn read(dir: &Path, sha: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
    if !image_digest(sha) {
        return Err(invalid());
    }
    if !directory(dir)? {
        return Ok(None);
    }
    let path = dir.join(sha);
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() && !disk::linked(&m) && m.len() <= limit as u64 => {}
        _ => return Err(invalid()),
    }
    let file = crate::sessions::open_checked(&dir.canonicalize()?.join(sha)).ok_or_else(invalid)?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit || crate::sha256_hex(&bytes) != sha {
        return Err(invalid());
    }
    Ok(Some(bytes))
}

#[derive(Default)]
struct References {
    images: BTreeSet<String>,
    files: BTreeMap<String, Option<u64>>,
    reports: BTreeSet<String>,
}

impl References {
    fn of(history: &Snapshot) -> io::Result<Self> {
        let mut refs = Self::default();
        let items = history
            .boards
            .values()
            .flat_map(|b| b.items.iter().map(|h| &h.item));
        for item in items.clone() {
            refs.reports.extend(
                item.events
                    .iter()
                    .filter_map(|e| e.report.as_deref())
                    .chain(item.evidence.iter().map(|e| e.report.as_str()))
                    .map(report_key),
            );
        }
        for q in items
            .filter_map(|i| i.question.as_ref())
            .chain(history.questions.iter().map(|e| &e.question))
        {
            if q.decisions.len() > super::super::super::DECISIONS_MAX {
                return Err(invalid());
            }
            for images in std::iter::once(&q.images).chain(q.decisions.iter().map(|d| &d.images)) {
                if images.len() > super::super::super::IMAGES_MAX {
                    return Err(invalid());
                }
                for image in images {
                    let sha = image
                        .url
                        .strip_prefix(IMAGE_REFERENCE)
                        .filter(|s| image_digest(s))
                        .ok_or_else(invalid)?;
                    refs.images.insert(sha.into());
                }
            }
        }
        for (_, mail) in &history.notices {
            let set = mail.attachments.as_ref().ok_or_else(invalid)?;
            for file in set.images.iter().chain(set.files.iter().map(|f| &f.file)) {
                if !image_digest(&file.sha256)
                    || file.size > ATTACHMENT_MAX_BYTES as u64
                    || refs
                        .files
                        .insert(file.sha256.clone(), Some(file.size))
                        .is_some_and(|n| n != Some(file.size))
                {
                    return Err(invalid());
                }
            }
        }
        Ok(refs)
    }

    fn report(&mut self, key: &str, sha: &str) -> io::Result<()> {
        if !self.reports.contains(key) || !image_digest(sha) {
            return Err(invalid());
        }
        self.files.entry(sha.into()).or_default();
        Ok(())
    }
}

impl Files {
    pub(super) fn capture(profile: &Path, history: &Snapshot) -> io::Result<Self> {
        let mut refs = References::of(history)?;
        let mut out = Self::default();
        let dir = profile.join(ATTACHMENTS);
        if !refs.reports.is_empty() && directory(&dir)? {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name();
                if let Some((sha, key, _)) = report_reference(&dir, &name.to_string_lossy())
                    && refs.reports.contains(key)
                {
                    refs.report(key, sha)?;
                    out.reports.insert((key.into(), sha.into()));
                }
            }
        }
        let mut left = TOTAL;
        let mut copy = |folder: &str, sha: &str, size: Option<u64>| {
            let bytes = read(&profile.join(folder), sha, left.min(ATTACHMENT_MAX_BYTES))?
                .ok_or_else(invalid)?;
            if size.is_some_and(|size| size != bytes.len() as u64)
                || (folder == IMAGE_SNAPSHOTS && !picture::valid_snapshot(&bytes))
            {
                return Err(invalid());
            }
            left -= bytes.len();
            Ok(STANDARD.encode(bytes))
        };
        for sha in refs.images {
            out.images
                .insert(sha.clone(), copy(IMAGE_SNAPSHOTS, &sha, None)?);
        }
        for (sha, size) in refs.files {
            out.files
                .insert(sha.clone(), copy(ATTACHMENTS, &sha, size)?);
        }
        Ok(out)
    }

    pub(super) fn check(&self, history: &Snapshot, profile: Option<&Path>) -> io::Result<()> {
        let mut refs = References::of(history)?;
        for (key, sha) in &self.reports {
            refs.report(key, sha)?;
        }
        if !self.images.keys().eq(&refs.images) || !self.files.keys().eq(refs.files.keys()) {
            return Err(invalid());
        }
        self.visit(profile, false, |sha, n| {
            if refs
                .files
                .get(sha)
                .copied()
                .flatten()
                .is_some_and(|size| size != n as u64)
            {
                return Err(invalid());
            }
            Ok(())
        })
    }

    fn visit(
        &self,
        profile: Option<&Path>,
        publish: bool,
        mut check_size: impl FnMut(&str, usize) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut left = TOTAL;
        for (folder, group) in [(IMAGE_SNAPSHOTS, &self.images), (ATTACHMENTS, &self.files)] {
            for (sha, encoded) in group {
                let limit = left.min(ATTACHMENT_MAX_BYTES);
                if !image_digest(sha) || encoded.len() > limit.div_ceil(3) * 4 {
                    return Err(invalid());
                }
                let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
                if bytes.len() > limit
                    || crate::sha256_hex(&bytes) != *sha
                    || (folder == IMAGE_SNAPSHOTS && !picture::valid_snapshot(&bytes))
                {
                    return Err(invalid());
                }
                check_size(sha, bytes.len())?;
                left -= bytes.len();
                if let Some(dir) = profile.map(|p| p.join(folder))
                    && read(&dir, sha, bytes.len())?.is_none()
                    && publish
                {
                    create(&dir, sha, &bytes)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn publish(&self, profile: &Path) -> io::Result<()> {
        self.visit(Some(profile), true, |_, _| Ok(()))?;
        for (key, sha) in &self.reports {
            if key.len() != 32
                || !key.bytes().all(|c| c.is_ascii_hexdigit())
                || !self.files.contains_key(sha)
            {
                return Err(invalid());
            }
            // No journal owner on the new host. The open board pins the report.
            let marker = format!("report.{sha}.{key}.{}", crate::sha256_hex(key.as_bytes()));
            create(&profile.join(ATTACHMENTS), &marker, &[])?;
        }
        Ok(())
    }
}

// Never replace a shared file, even if another writer won the race.
fn create(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    crate::disk::tree::make_dirs(dir, 0o700).map_err(|e| io::Error::other(e.message))?;
    if !directory(dir)? {
        return Err(invalid());
    }
    let path = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    if let Err(e) = tmp.persist_noclobber(&path) {
        if e.error.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.error);
        }
        if bytes.is_empty() {
            let m = path.symlink_metadata()?;
            if !m.is_file() || disk::linked(&m) || m.len() != 0 {
                return Err(invalid());
            }
        } else if read(dir, name, bytes.len())?.is_none() {
            return Err(invalid());
        }
    }
    #[cfg(unix)]
    crate::disk::tree::sync_dir(dir)?;
    Ok(())
}
