//! Blob publication and deletion share a profile lock. Readers do not take it:
//! a disappearing picture is a missing attachment, never a failed conversation.
//! Take this before a journal stripe, never while draining a queued update.
use super::*;
use regex::bytes::Regex;
use std::collections::HashSet;

// Durable references are small. Legacy inline pictures and tool outputs can
// run to hundreds of MiB. Never materialize those just to delete a session.
pub(super) const MAX_SCAN_ROW: usize = 4 * 1024 * 1024;
static MARKER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("reportSha256|imageSha256|momo-image:").unwrap());

pub(super) fn lock(store: &JournalStore, exclusive: bool) -> Result<fs::File, AgentError> {
    if !store.trusted_root()? {
        if exclusive {
            return Err(untrusted_journal(store.root(), "has no attachment store"));
        }
        // A snapshot may be the first write into a new profile.
        crate::disk::tree::make_dirs(store.root(), 0o700).map_err(|error| {
            AgentError::Transport {
                message: error.message,
            }
        })?;
        if !store.trusted_root()? {
            return Err(untrusted_journal(store.root(), "has no attachment store"));
        }
    }
    let path = store.root().canonicalize()?.join(".attachment-lock");
    let mut options = OpenOptions::new();
    options.create_new(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            images::open_file(&path, Some(0))?
        }
        Err(error) => return Err(error.into()),
    };
    if exclusive {
        file.lock()?;
    } else {
        file.lock_shared()?;
    }
    same_journal_file(&file.metadata()?, &images::check_file(&path, Some(0))?)?;
    Ok(file)
}

#[derive(Default)]
pub(super) struct References {
    images: HashSet<String>,
    reports: HashSet<String>,
    unknown_images: bool,
    uncertain: bool,
}

impl References {
    fn empty(&self) -> bool {
        self.images.is_empty() && self.reports.is_empty()
    }

    fn observe(
        &mut self,
        store: &JournalStore,
        entry: &mut JournalEntry,
    ) -> Result<(), AgentError> {
        reports::unpack(store.root(), entry, false)?;
        if let JournalEntry::Metadata { key, value, .. } = entry
            && key.starts_with("momo-mail:")
        {
            let Ok(mut mail) = serde_json::from_str::<SessionMail>(value) else {
                self.uncertain = true;
                return Ok(());
            };
            if mail.key != *key {
                self.uncertain = true;
                return Ok(());
            }
            if mail.content.is_object() {
                let Some(digest) = mail.content["reportSha256"]
                    .as_str()
                    .filter(|s| images::valid_digest(s))
                else {
                    self.uncertain = true;
                    return Ok(());
                };
                self.reports.insert(digest.to_owned());
                if let Some(digests) = mail.content["imageSha256"].as_array() {
                    for item in digests {
                        if let Some(id) = item.as_str().filter(|s| images::valid_digest(s)) {
                            self.images.insert(id.to_owned());
                        } else {
                            self.unknown_images = true;
                        }
                    }
                } else {
                    // A legacy receipt lacks a manifest. If the verified body
                    // is unavailable, no image can be proved unreferenced.
                    reports::body_limited(store.root(), &mut mail, MAX_SCAN_ROW as u64);
                    self.unknown_images |= mail.content.is_object();
                    self.images.extend(images::mail_images(&mail.content));
                }
                return Ok(());
            }
        }
        images::entry_images(store.root(), entry, &mut |_, data| {
            if let Some(digest) = images::blob_digest(data) {
                self.images.insert(digest.to_owned());
            } else if data.starts_with("momo-image:") {
                self.unknown_images = true;
            }
            Ok(())
        })
    }

    /// A candidate must have belonged to this deleted journal. Unrelated files
    /// and old, unreferenced blobs are never swept by a session deletion.
    pub(super) fn reclaim(mut self, store: &JournalStore) -> Result<(), AgentError> {
        if self.empty() {
            return Ok(());
        }
        for id in store.list_ids()? {
            let file = store.open_catalog_file(&id)?.ok_or_else(|| {
                untrusted_journal(store.root(), "cannot verify remaining journals")
            })?;
            let kept = references(store, &file)?;
            if kept.uncertain {
                return Err(untrusted_journal(
                    store.root(),
                    "cannot verify remaining attachment references",
                ));
            }
            self.reports.retain(|id| !kept.reports.contains(id));
            if kept.unknown_images {
                self.images.clear();
            } else {
                self.images.retain(|id| !kept.images.contains(id));
            }
            if self.empty() {
                return Ok(());
            }
        }
        let mut failure = None;
        for (folder, digests) in [("reports", self.reports), ("images", self.images)] {
            for digest in digests {
                if let Err(error) = remove(store.root(), folder, &digest) {
                    failure = Some(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

pub(super) fn references(
    store: &JournalStore,
    mut file: &fs::File,
) -> Result<References, AgentError> {
    let mut found = References::default();
    file.rewind()?;
    let mut rows = BufReader::new(file.take(file.metadata()?.len()));
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut rows)
            .take(MAX_SCAN_ROW as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        if line.len() == MAX_SCAN_ROW && !line.ends_with(b"\n") {
            // Retain overlap so a marker split across chunks cannot be lost.
            loop {
                if MARKER.is_match(&line) {
                    found.uncertain = true;
                    if !line.ends_with(b"\n") {
                        rows.skip_until(b'\n')?;
                    }
                    break;
                }
                if line.ends_with(b"\n") {
                    break;
                }
                line.drain(..line.len() - 16);
                if (&mut rows)
                    .take((MAX_SCAN_ROW - 16) as u64)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    break;
                }
            }
            continue;
        }
        if MARKER.is_match(&line) {
            match serde_json::from_slice(&line) {
                Ok(mut entry) => found.observe(store, &mut entry)?,
                Err(_) => found.uncertain = true,
            }
        }
    }
    Ok(found)
}

fn remove(root: &Path, folder: &str, digest: &str) -> Result<(), AgentError> {
    if !images::valid_digest(digest) {
        return Ok(());
    }
    let dir = images::storage_dir(root, folder, false)?;
    let path = dir.join(digest);
    if regular_journal(&path)?.is_none() {
        return Ok(());
    }
    let file = images::open_file(&path, None)?;
    if dir != images::storage_dir(root, folder, false)? {
        return Err(untrusted_journal(
            &path,
            "attachment directory changed before deletion",
        ));
    }
    same_journal_file(&file.metadata()?, &images::check_file(&path, None)?)?;
    #[cfg(windows)]
    if crate::sys::file_identity(&file)?
        != crate::sys::file_identity(&images::open_file(&path, None)?)?
    {
        return Err(untrusted_journal(
            &path,
            "attachment changed before deletion",
        ));
    }
    fs::remove_file(&path)?;
    Ok(())
}
