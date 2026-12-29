//! Keep the exact inline spelling (including padding) once per profile. The delivery
//! attachment store expires files when the outbox lets go, long before a journal does.

use super::{
    AgentError, ConversationRole, JournalEntry, JournalStore, SessionMail, TurnAttachment,
    regular_journal, replace_journal, same_journal_file, untrusted_journal,
};
use regex::bytes::Regex;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::io::{BufRead, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

// A colon cannot occur in an inline base64 payload. Only the digest becomes a file name.
const PREFIX: &str = "momo-image:sha256:";

struct Reference<'a> {
    digest: &'a str,
    stored: usize,
    decoded: usize,
    // A compact replay may name bytes in the verified legacy journal itself.
    source: Option<(&'a str, u64)>,
}

pub(super) fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse(value: &str) -> Option<Reference<'_>> {
    let (digest, lengths) = value.strip_prefix(PREFIX)?.split_once(':')?;
    if !valid_digest(digest) {
        return None;
    }
    let (stored, tail) = lengths.split_once(':')?;
    let (decoded, source) = if let Some((decoded, location)) = tail.split_once(':') {
        let (id, offset) = location.split_once(':')?;
        if super::validate_journal_id(id).ok()? != id {
            return None;
        }
        (decoded, Some((id, offset.parse().ok()?)))
    } else {
        (tail, None)
    };
    let length = |s: &str| {
        let value = s.parse::<usize>().ok()?;
        (s.as_bytes()[0].is_ascii_digit() && (s.len() == 1 || !s.starts_with('0'))).then_some(value)
    };
    let stored = length(stored)?;
    let decoded = length(decoded)?;
    (decoded <= stored.checked_mul(3)? / 4).then_some(Reference {
        digest,
        stored,
        decoded,
        source,
    })
}

/// Media accounting for a CLI conversation does not need to read the pictures.
pub(super) fn reference_len(value: &str) -> Option<usize> {
    parse(value).map(|r| r.decoded)
}

pub(super) fn blob_digest(data: &str) -> Option<&str> {
    parse(data).filter(|r| r.source.is_none()).map(|r| r.digest)
}

pub(super) fn mail_images(content: &Value) -> Vec<String> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "image")
        .flat_map(|block| {
            ["data", "dataBase64", "data_base64"]
                .into_iter()
                .filter_map(move |field| blob_digest(block[field].as_str()?).map(str::to_owned))
        })
        .collect()
}

fn decoded_len(data: &str) -> usize {
    let payload = data
        .strip_prefix("data:")
        .and_then(|uri| uri.split_once(";base64,"))
        .map_or(data, |(_, payload)| payload);
    payload.trim_end_matches('=').len() * 3 / 4
}

pub(super) fn storage_dir(root: &Path, folder: &str, create: bool) -> Result<PathBuf, AgentError> {
    let check = |path: &Path| {
        if create {
            crate::disk::tree::make_dirs(path, 0o700).map_err(|error| AgentError::Transport {
                message: error.message,
            })?;
        }
        if !JournalStore::new(path).trusted_root()? {
            return Err(untrusted_journal(path, "is missing"));
        }
        Ok(())
    };
    check(root)?;
    let dir = root.canonicalize()?.join(folder);
    check(&dir)?;
    Ok(dir)
}

pub(super) fn check_file(
    path: &Path,
    stored: Option<usize>,
) -> Result<std::fs::Metadata, AgentError> {
    let invalid = || untrusted_journal(path, "does not match its content reference");
    let meta = regular_journal(path)?.ok_or_else(invalid)?;
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(invalid());
    }
    if stored.is_some_and(|len| meta.len() != len as u64) {
        return Err(invalid());
    }
    Ok(meta)
}

pub(super) fn open_file(path: &Path, stored: Option<usize>) -> Result<std::fs::File, AgentError> {
    let invalid = || untrusted_journal(path, "is not a regular file");
    let meta = check_file(path, stored)?;
    let file = crate::hooks::open_session(path).ok_or_else(invalid)?;
    same_journal_file(&meta, &file.metadata()?)?;
    #[cfg(windows)]
    if winapi_util::file::information(&file)?.number_of_links() != 1 {
        return Err(invalid());
    }
    Ok(file)
}

fn referenced_image<'a>(
    root: &Path,
    data: &'a str,
) -> Result<(Reference<'a>, PathBuf), AgentError> {
    let reference =
        parse(data).ok_or_else(|| untrusted_journal(root, "has an invalid image reference"))?;
    let path = storage_dir(root, "images", false)?.join(reference.digest);
    Ok((reference, path))
}

fn save(root: &Path, data: &mut String) -> Result<(), AgentError> {
    if parse(data).is_some_and(|reference| reference.source.is_some()) {
        // Only an actual rewrite or promotion needs a durable copy.
        load(root, data)?;
    }
    if data.starts_with(PREFIX) {
        // A lazy journal rewrite can supply the reference again. Check the file
        // without allocating its contents. A reader verifies the digest on use.
        let (reference, path) = referenced_image(root, data)?;
        check_file(&path, Some(reference.stored))?;
        return Ok(());
    }
    *data = publish(
        root,
        &crate::sha256_hex(data.as_bytes()),
        data.len(),
        decoded_len(data),
        data.as_bytes(),
    )?;
    Ok(())
}

fn publish(
    root: &Path,
    digest: &str,
    stored: usize,
    decoded: usize,
    input: impl Read,
) -> Result<String, AgentError> {
    save_blob(root, "images", digest, stored, input)?;
    Ok(format!("{PREFIX}{digest}:{stored}:{decoded}"))
}

pub(super) fn save_report(root: &Path, json: &str) -> Result<String, AgentError> {
    let digest = crate::sha256_hex(json.as_bytes());
    save_blob(root, "reports", &digest, json.len(), json.as_bytes())?;
    Ok(digest)
}

pub(super) fn load_report(root: &Path, digest: &str, max_bytes: u64) -> Result<String, AgentError> {
    if !valid_digest(digest) {
        return Err(untrusted_journal(root, "has an invalid report reference"));
    }
    let path = storage_dir(root, "reports", false)?.join(digest);
    load_blob(&path, digest, None, max_bytes)
}

fn save_blob(
    root: &Path,
    folder: &str,
    digest: &str,
    stored: usize,
    mut input: impl Read,
) -> Result<(), AgentError> {
    let path = storage_dir(root, folder, true)?.join(digest);
    if regular_journal(&path)?.is_some() {
        // The same picture can occur in both a report and the turn it wakes.
        // Verify the existing file without allocating another copy of the picture.
        let mut file = open_file(&path, Some(stored))?;
        let mut buf = [0u8; 16 * 1024];
        let mut hash = Sha256::new();
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
        }
        if crate::hex(&hash.finalize()) != digest {
            return Err(untrusted_journal(&path, "contains different data"));
        }
    } else {
        replace_journal(&path, |writer| {
            if std::io::copy(&mut input, writer)? != stored as u64 {
                return Err(std::io::Error::other("Incomplete journal content"));
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn load_blob(
    path: &Path,
    digest: &str,
    stored: Option<usize>,
    max_bytes: u64,
) -> Result<String, AgentError> {
    let file = open_file(path, stored)?;
    let len = file.metadata()?.len();
    if len > max_bytes {
        return Err(untrusted_journal(path, "exceeds the attachment scan limit"));
    }
    let mut data = String::new();
    file.take(len.saturating_add(1)).read_to_string(&mut data)?;
    if data.len() as u64 != len || crate::sha256_hex(data.as_bytes()) != digest {
        return Err(untrusted_journal(
            path,
            "does not match its content reference",
        ));
    }
    Ok(data)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// How many saved pictures this test's thread read back into memory.
    pub static PICTURE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn load(root: &Path, data: &mut String) -> Result<(), AgentError> {
    if data.starts_with(PREFIX) {
        #[cfg(any(test, feature = "test-support"))]
        PICTURE_READS.with(|reads| reads.set(reads.get() + 1));
        let reference =
            parse(data).ok_or_else(|| untrusted_journal(root, "has an invalid image reference"))?;
        // An already displayed page can still name a retired journal. Its
        // successor published exactly these bytes under the verified digest.
        let source = reference
            .source
            .map(|(id, offset)| (JournalStore::new(root), id, offset));
        let stored = if let Some((store, id, offset)) = source
            && store.trusted_root()?
            && regular_journal(&store.path_for(id)?)?.is_some()
        {
            // Offset is relative to the end of the header: renaming a chat can change its length.
            let (_, file) = store.verified_catalog_file(id)?;
            let mut reader = std::io::BufReader::new(file);
            let header = reader.skip_until(b'\n')? as u64;
            let start = header
                .checked_add(offset)
                .ok_or_else(|| untrusted_journal(root, "invalid image offset"))?;
            reader.seek(std::io::SeekFrom::Start(start))?;
            let mut value = String::new();
            reader
                .take(reference.stored as u64)
                .read_to_string(&mut value)?;
            if value.len() != reference.stored
                || crate::sha256_hex(value.as_bytes()) != reference.digest
                || END
                    .find(value.as_bytes())
                    .is_some_and(|hit| !value[hit.start()..].trim_matches('=').is_empty())
            {
                return Err(untrusted_journal(root, "invalid inline image reference"));
            }
            value
        } else {
            let path = storage_dir(root, "images", false)?.join(reference.digest);
            load_blob(
                &path,
                reference.digest,
                Some(reference.stored),
                reference.stored as u64,
            )?
        };
        if decoded_len(&stored) != reference.decoded {
            return Err(untrusted_journal(
                root,
                "does not match its image reference",
            ));
        }
        *data = stored;
    }
    Ok(())
}

type Visit<'a> = &'a mut dyn FnMut(&Path, &mut String) -> Result<(), AgentError>;

fn attachment(root: &Path, item: &mut TurnAttachment, visit: Visit<'_>) -> Result<(), AgentError> {
    if crate::agent::attachments::is_image(item)
        && let Some(data) = &mut item.data_base64
    {
        visit(root, data)?;
    }
    Ok(())
}

fn blocks(root: &Path, content: &mut Value, visit: Visit<'_>) -> Result<(), AgentError> {
    let Some(blocks) = content.as_array_mut() else {
        return Ok(());
    };
    for block in blocks {
        if block["type"] == "image" {
            for key in ["data", "dataBase64", "data_base64"] {
                if let Some(Value::String(data)) = block.get_mut(key) {
                    visit(root, data)?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn entry_images(
    root: &Path,
    entry: &mut JournalEntry,
    visit: Visit<'_>,
) -> Result<(), AgentError> {
    match entry {
        JournalEntry::Message { message, .. } if message.role == ConversationRole::User => {
            for item in &mut message.attachments {
                attachment(root, item, visit)?;
            }
        }
        JournalEntry::Metadata { key, value, .. } if key.starts_with("momo-mail:") => {
            // Mail details list file names and kinds. Only the content blocks carry bytes.
            // Preserve unknown metadata from older and newer writers.
            if value.contains("\"image\"")
                && let Ok(mut mail) = serde_json::from_str::<Value>(value)
                && mail["key"].as_str() == Some(key.as_str())
                && let Some(content) = mail.get_mut("content")
            {
                blocks(root, content, visit)?;
                *value = serde_json::to_string(&mail)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn externalize(root: &Path, entry: &mut JournalEntry) -> Result<(), AgentError> {
    entry_images(root, entry, &mut save)
}

fn keep_image(root: &Path, data: &mut String, expand: bool) -> bool {
    if !data.starts_with(PREFIX) {
        return true;
    }
    if expand {
        return load(root, data).is_ok();
    }
    // Defer the full hash check until display. Old inline references are
    // generated by this replay and verified against their source on use.
    parse(data).is_some_and(|reference| {
        reference.source.is_some()
            || referenced_image(root, data)
                .and_then(|(_, path)| check_file(&path, Some(reference.stored)))
                .is_ok()
    })
}

pub(super) fn restore_attachments(root: &Path, items: &mut Vec<TurnAttachment>, expand: bool) {
    items.retain_mut(|item| {
        attachment(root, item, &mut |_, data| {
            keep_image(root, data, expand)
                .then_some(())
                .ok_or_else(|| untrusted_journal(root, "picture unavailable"))
        })
        .is_ok()
    });
}

fn restore_blocks(root: &Path, content: &mut Value, expand: bool) {
    if let Some(entries) = content.as_array_mut() {
        entries.retain_mut(|block| {
            block["type"] != "image"
                || ["data", "dataBase64", "data_base64"]
                    .into_iter()
                    .all(|key| match block.get_mut(key) {
                        Some(Value::String(data)) => keep_image(root, data, expand),
                        _ => true,
                    })
        });
    }
}

pub(super) fn replay(
    root: &Path,
    entry: &mut JournalEntry,
    expand: bool,
) -> Result<(), AgentError> {
    match entry {
        JournalEntry::Message { message, .. } if message.role == ConversationRole::User => {
            restore_attachments(root, &mut message.attachments, expand);
        }
        JournalEntry::Metadata { key, value, .. }
            if key.starts_with("momo-mail:") && value.contains(PREFIX) =>
        {
            if let Ok(mut mail) = serde_json::from_str::<SessionMail>(value)
                && mail.key == *key
            {
                restore_blocks(root, &mut mail.content, expand);
                *value = serde_json::to_string(&mail)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
fn restore(root: &Path, entry: &mut JournalEntry) -> Result<(), AgentError> {
    replay(root, entry, true)
}

// Replace bytes in the lane only after the referencing JSONL has committed.
fn address(_: &Path, data: &mut String) -> Result<(), AgentError> {
    if let Some(reference) = parse(data).filter(|r| r.source.is_some()) {
        // The durable write copied this inline picture. The source journal
        // can now be retired, so the live history must use the blob too.
        *data = format!(
            "{PREFIX}{}:{}:{}",
            reference.digest, reference.stored, reference.decoded
        );
    } else if !data.starts_with(PREFIX) {
        *data = format!(
            "{PREFIX}{}:{}:{}",
            crate::sha256_hex(data.as_bytes()),
            data.len(),
            decoded_len(data)
        );
    }
    Ok(())
}

pub(super) fn compact_mail(root: &Path, mail: &mut SessionMail) -> Result<(), AgentError> {
    blocks(root, &mut mail.content, &mut address)
}

pub(super) fn compact_attachment(root: &Path, item: &mut TurnAttachment) -> Result<(), AgentError> {
    attachment(root, item, &mut address)
}

pub(super) fn restore_mail(root: &Path, mail: &mut SessionMail) -> Result<(), AgentError> {
    restore_blocks(root, &mut mail.content, true);
    Ok(())
}

#[cfg(test)]
fn restore_attachment(root: &Path, item: &mut TurnAttachment) -> Result<(), AgentError> {
    attachment(root, item, &mut load)
}

#[cfg(test)]
fn externalize_attachment(root: &Path, item: &mut TurnAttachment) -> Result<(), AgentError> {
    attachment(root, item, &mut save)
}

pub(super) fn expand_images(root: &Path, row: &mut Value) -> Result<(), AgentError> {
    if let Some(content) = row.get_mut("content") {
        restore_blocks(root, content, true);
    }
    Ok(())
}

const CHUNK: usize = 64 * 1024;

// Candidate fields in a canonical user message and in JSON inside a mail metadata string.
// A match alone never authorizes a replacement. The ordinary typed reader checks its position below.
static FIELD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""dataBase64":"|\\"(?:data|dataBase64|data_base64)\\":\\""#).unwrap()
});
static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:[^A-Za-z0-9+/=])").unwrap());

struct Candidate {
    offset: usize,
    original: usize,
    token: String,
    file: std::fs::File,
    digest: String,
    stored: usize,
    decoded: Option<usize>,
    image: bool,
}

fn chunk(reader: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<usize> {
    reader.take(CHUNK as u64).read_until(b'\n', line)
}

/// A candidate is a long run of base64 characters. Keep the surrounding JSON,
/// including every escape and delimiter, byte for byte. A private temporary file
/// lets us put the run back even if the line turns out to be malformed.
fn stage(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    offset: usize,
    consumed: &mut usize,
    discard: bool,
) -> Result<Option<Candidate>, AgentError> {
    use std::hash::{BuildHasher, RandomState};
    let original = *consumed - (line.len() - offset);
    let mut file = (!discard).then(tempfile::tempfile).transpose()?;
    let mut hash = Sha256::new();
    let mut stored = 0;
    let mut padding = 0;
    let mut canonical = true;
    loop {
        let rest = &line[offset..];
        let end = END.find(rest).map(|hit| hit.start());
        let bytes = &rest[..end.unwrap_or(rest.len())];
        if let Some(file) = &mut file {
            file.write_all(bytes)?;
            hash.update(bytes);
        }
        if padding > 0 || bytes.contains(&b'=') {
            let tail = bytes.iter().rev().take_while(|&&b| b == b'=').count();
            let data = &bytes[..bytes.len() - tail];
            canonical &= (padding == 0 || data.is_empty()) && !data.contains(&b'=');
            padding += tail;
        }
        stored += bytes.len();
        line.drain(offset..offset + bytes.len());
        if end.is_some() {
            break;
        }
        let n = chunk(reader, line)?;
        *consumed += n;
        if n == 0 {
            break;
        }
    }
    let Some(mut file) = file else {
        return Ok(None);
    };
    let token = format!("momo-staged:{}", RandomState::new().hash_one(offset));
    line.splice(offset..offset, token.bytes());
    file.rewind()?;
    Ok(Some(Candidate {
        offset,
        original,
        token,
        file,
        digest: crate::hex(&hash.finalize()),
        stored,
        decoded: (canonical && padding <= 2 && stored.is_multiple_of(4))
            .then_some((stored - padding) * 3 / 4),
        image: false,
    }))
}

/// Replay old journals without retaining a multi-megabyte JSON line for each
/// inline image. The caller uses the original byte count to recover a torn tail.
pub(super) fn read_compact_line(
    root: &Path,
    source: (&str, u64),
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    state: bool,
) -> Result<usize, AgentError> {
    let begin = line.len();
    let mut consumed = chunk(reader, line)?;
    if consumed < CHUNK || line.ends_with(b"\n") {
        return Ok(consumed);
    }
    let head = &line[begin..];
    if !head.starts_with(br#"{"type":"message","#) && !head.starts_with(br#"{"type":"metadata","#) {
        return Ok(consumed + reader.read_until(b'\n', line)?);
    }
    // For a metadata lookup only the original offset of the last user input
    // matters. A pending retry reads that row from the verified file on demand.
    let discard = state && head.starts_with(br#"{"type":"message","#);
    let mut scan = begin;
    let mut pending = Vec::new();
    loop {
        if let Some(hit) = FIELD.find(&line[scan..]) {
            scan += hit.end();
            if line.len() - scan < CHUNK && !line.ends_with(b"\n") {
                consumed += chunk(reader, line)?;
            }
            if line.len() - scan >= CHUNK
                && !END.is_match(&line[scan..scan + CHUNK])
                && let Some(part) = stage(reader, line, scan, &mut consumed, discard)?
            {
                scan += part.token.len();
                pending.push(part);
            }
        } else {
            if line.ends_with(b"\n") {
                break;
            }
            // Retain overlap for a field name split across chunks.
            scan = scan.max(line.len().saturating_sub(32));
            let n = chunk(reader, line)?;
            consumed += n;
            if n == 0 {
                break;
            }
        }
    }
    if pending.is_empty() {
        return Ok(consumed);
    }
    if let Ok(mut entry) = serde_json::from_slice::<JournalEntry>(&line[begin..]) {
        entry_images(root, &mut entry, &mut |_, data| {
            if let Some(part) = pending.iter_mut().find(|part| part.token == *data) {
                part.image = true;
            }
            Ok(())
        })?;
    }
    let marked = std::mem::take(line);
    let mut pos = 0;
    for mut part in pending {
        line.extend_from_slice(&marked[pos..part.offset]);
        pos = part.offset + part.token.len();
        if part.image
            && let Some(decoded) = part.decoded
        {
            let (id, start) = source;
            let reference = format!(
                "{PREFIX}{}:{}:{decoded}:{id}:{}",
                part.digest,
                part.stored,
                start + part.original as u64
            );
            line.extend_from_slice(reference.as_bytes());
        } else {
            part.file.read_to_end(line)?;
        }
    }
    line.extend_from_slice(&marked[pos..]);
    Ok(consumed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::journal::ConversationMessage;
    use serde_json::json;
    use std::fs;

    fn picture(data: &str) -> TurnAttachment {
        TurnAttachment {
            name: "screenshot.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(data.into()),
            client_message_id: Some("receipt".into()),
            path: None,
        }
    }

    #[test]
    fn reports_are_private_to_their_store_and_checked_before_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let report = json!({"content":"보고서".repeat(CHUNK),"details":{"id":"id"}}).to_string();
        let digest = save_report(root, &report).unwrap();
        assert_eq!(digest, crate::sha256_hex(report.as_bytes()));
        assert_eq!(save_report(root, &report).unwrap(), digest);
        assert!(load_report(root, &digest, (report.len() - 1) as u64).is_err());
        assert_eq!(
            load_report(root, &digest, report.len() as u64).unwrap(),
            report
        );
        assert!(load_report(root, &format!("../reports/{digest}"), u64::MAX).is_err());
        assert!(!root.join("images").exists());
        let path = root.join("reports").join(&digest);
        fs::write(&path, report.replace("id", "no")).unwrap();
        assert!(load_report(root, &digest, u64::MAX).is_err());
        fs::remove_file(path).unwrap();
        assert!(load_report(root, &digest, u64::MAX).is_err());
    }

    #[test]
    fn old_journals_stream_pictures_across_chunk_boundaries_and_keep_original_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let data = "AA+/".repeat(8 * CHUNK) + "AQ==";
        let mut turn = JournalEntry::Message {
            seq: 1,
            timestamp_ms: 2,
            message: ConversationMessage::user_with_attachments(
                "한글 \"",
                vec![picture(&data), picture(&data)],
            ),
        };
        // Split the first field name across two reads.
        let encoded = serde_json::to_vec(&turn).unwrap();
        let at = FIELD.find(&encoded).unwrap().start();
        if let JournalEntry::Message { message, .. } = &mut turn {
            message.content.push_str(&"t".repeat(CHUNK - at - 4));
        }
        let mail = SessionMail {
            key: "momo-mail:one".into(),
            details: json!({"id":"one"}),
            content: json!([
                {"type":"text","text":"한글 \"\\\n"},
                {"type":"image","data":data,"mimeType":"image/png"}
            ]),
            wake: true,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        for original in [turn, mail.entry().unwrap()] {
            let mut raw = serde_json::to_vec(&original).unwrap();
            raw.extend_from_slice(b"\r\nnext\n");
            let file = JournalStore::new(dir.path())
                .create_if_absent(&super::super::JournalHeader::new(
                    "legacy",
                    super::super::BackendId::ProviderCli(super::super::ProviderCliKind::Codex),
                ))
                .unwrap();
            let mut bytes = std::fs::read(&file).unwrap();
            bytes.truncate(bytes.iter().position(|b| *b == b'\n').unwrap() + 1);
            bytes.extend_from_slice(&raw);
            std::fs::write(&file, bytes).unwrap();
            let mut reader = std::io::BufReader::with_capacity(4093, raw.as_slice());
            let mut line = Vec::new();
            let n = read_compact_line(dir.path(), ("legacy", 0), &mut reader, &mut line, false)
                .unwrap();
            assert_eq!(n, raw.len() - 5);
            assert!(line.ends_with(b"\r\n"));
            assert!(line.len() < 2 * CHUNK);
            let mut actual: JournalEntry = serde_json::from_slice(&line).unwrap();
            restore(dir.path(), &mut actual).unwrap();
            assert_eq!(actual, original);
            line.clear();
            assert_eq!(
                read_compact_line(dir.path(), ("legacy", 0), &mut reader, &mut line, false)
                    .unwrap(),
                5
            );
            assert_eq!(line, b"next\n");
        }
        assert!(!dir.path().join("images").exists());
    }

    #[test]
    fn lookalikes_and_torn_rows_retain_every_byte() {
        let dir = tempfile::tempdir().unwrap();
        let data = "A".repeat(2 * CHUNK);
        let mut text = picture(&data);
        text.mime_type = "text/plain".into();
        let message = JournalEntry::Message {
            seq: 1,
            timestamp_ms: 1,
            message: ConversationMessage::user_with_attachments("🖌", vec![text]),
        };
        let mail = SessionMail {
            key: "momo-mail:two".into(),
            details: json!({"data":data}),
            content: json!([{"type":"text","data":data,"text":"report"}]),
            wake: false,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        let mut torn = serde_json::to_vec(&message).unwrap();
        torn.truncate(torn.len() - 50);
        for raw in [
            serde_json::to_vec(&message).unwrap(),
            serde_json::to_vec(&mail.entry().unwrap()).unwrap(),
            torn,
        ] {
            let mut line = Vec::new();
            let n = read_compact_line(
                dir.path(),
                ("legacy", 0),
                &mut raw.as_slice(),
                &mut line,
                false,
            )
            .unwrap();
            assert_eq!(n, raw.len());
            assert_eq!(line, raw);
        }
        assert!(!dir.path().join("images").exists());
    }

    #[test]
    fn a_turn_and_its_mail_share_one_picture_and_both_restore_the_original_payload() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let data = "AAAA".repeat(5000) + "AQ==";
        let turn = JournalEntry::Message {
            seq: 1,
            timestamp_ms: 2,
            message: ConversationMessage::user_with_attachments("prompt", vec![picture(&data)]),
        };
        let mail = SessionMail {
            key: "momo-mail:one".into(),
            details: json!({"id":"one","attachments":[{"name":"file","kind":"image"}]}),
            content: json!([
                {"type":"text","text":"report"},
                {"type":"image","data":data,"mimeType":"image/png","clientMessageId":"receipt"}
            ]),
            wake: true,
            folded: false,
            timestamp: 1,
            accepted: false,
        };
        for original in [turn, mail.entry().unwrap()] {
            let mut entry = original.clone();
            restore(root, &mut entry).unwrap();
            assert_eq!(entry, original, "legacy inline data");
            externalize(root, &mut entry).unwrap();
            assert!(serde_json::to_vec(&entry).unwrap().len() < 1024);
            let saved = entry.clone();
            externalize(root, &mut entry).unwrap();
            assert_eq!(entry, saved);
            if let JournalEntry::Metadata { value, .. } = &entry {
                let mut lightweight: SessionMail = serde_json::from_str(value).unwrap();
                let reference = lightweight.content[1]["data"].as_str().unwrap();
                assert_eq!(reference_len(reference), Some(15001));
                let mut row = lightweight.message();
                expand_images(root, &mut row).unwrap();
                assert_eq!(row, mail.message());
                restore_mail(root, &mut lightweight).unwrap();
                assert_eq!(lightweight, mail);
            }
            restore(root, &mut entry).unwrap();
            assert_eq!(entry, original);
        }
        let images = root.join("images");
        assert_eq!(fs::read_dir(&images).unwrap().count(), 1);
        let path = images.join(crate::sha256_hex(data.as_bytes()));
        assert_eq!(fs::read_to_string(&path).unwrap(), data);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            for path in [images, path] {
                assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
            }
        }
    }

    #[test]
    fn attachment_pages_preserve_data_uris_padding_and_path_only_items() {
        let dir = tempfile::tempdir().unwrap();
        for (data, count) in [("AQ==", 1), ("data:image/png;base64,AQI=", 2), ("AQID", 3)] {
            let original = picture(data);
            let mut item = original.clone();
            externalize_attachment(dir.path(), &mut item).unwrap();
            assert_eq!(
                reference_len(item.data_base64.as_deref().unwrap()),
                Some(count)
            );
            restore_attachment(dir.path(), &mut item).unwrap();
            assert_eq!(item, original);
        }
        let mut file = picture("");
        file.data_base64 = None;
        file.path = Some("screenshot.png".into());
        let original = file.clone();
        externalize_attachment(dir.path(), &mut file).unwrap();
        restore_attachment(dir.path(), &mut file).unwrap();
        assert_eq!(file, original);
    }

    #[test]
    fn image_budget_matches_inline_and_compact_history_with_mixed_attachments() {
        use crate::agent::attachments::InlineMedia;

        let dir = tempfile::tempdir().unwrap();
        let mut items = [picture("AQI="), picture("b2s="), picture("")];
        items[0].mime_type = " IMAGE/PNG ".into();
        items[1].mime_type = "text/plain".into();
        items[2].path = Some("shot.png".into());
        items[2].data_base64 = None;
        let original = items.clone();
        let expected = InlineMedia { count: 1, bytes: 2 };
        assert_eq!(InlineMedia::images(&items), expected);
        for item in &mut items {
            externalize_attachment(dir.path(), item).unwrap();
        }
        assert_eq!(InlineMedia::images(&items), expected);
        assert_eq!(items[1..], original[1..]);
        restore_attachment(dir.path(), &mut items[0]).unwrap();
        assert_eq!(items, original);
    }

    #[test]
    fn malformed_missing_and_changed_images_never_become_model_input() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for bad in ["../secret", "C:\\secret", &"A".repeat(64), &"/".repeat(64)] {
            let mut value = format!("{PREFIX}{bad}:4:1");
            assert_eq!(reference_len(&value), None);
            assert!(load(root, &mut value).is_err());
        }
        let mut value = "AQ==".to_owned();
        save(root, &mut value).unwrap();
        let (_, path) = referenced_image(root, &value).unwrap();
        let mut forged = value.replace(":4:1", ":4:2");
        assert!(load(root, &mut forged).is_err());
        fs::write(&path, "Ag==").unwrap();
        assert!(load(root, &mut value).is_err());
        assert!(save(root, &mut "AQ==".into()).is_err());
        fs::remove_file(&path).unwrap();
        assert!(load(root, &mut value).is_err());
        assert!(save(root, &mut value).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_cannot_redirect_image_reads_or_writes() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = dir.path();
        let images = root.join("images");
        symlink(outside.path(), &images).unwrap();
        assert!(save(root, &mut "AQ==".into()).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
        fs::remove_file(&images).unwrap();
        let mut value = "AQ==".to_owned();
        save(root, &mut value).unwrap();
        let (_, path) = referenced_image(root, &value).unwrap();
        let other = outside.path().join("other");
        fs::rename(&path, &other).unwrap();
        symlink(&other, &path).unwrap();
        assert!(load(root, &mut value).is_err());
        assert!(save(root, &mut "AQ==".into()).is_err());
        fs::remove_file(&path).unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(load(root, &mut value).is_err());
    }
}
