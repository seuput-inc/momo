//! Lazy, versioned structural index for a verified native bot journal.
//! Never save words, URLs, snippets or token hashes. Offsets are only hints:
//! re-read a complete message from the authorized handle for every match.
use crate::agent::backends::direct_api::ConversationRole;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::SystemTime;

const VERSION: u8 = 1;
const USER: u8 = 1;
const URL: u8 = 2;
const UNICODE: u8 = 4;
const MAX_LINE: u64 = 1024 * 1024;
// Keep foreground work bounded even on journals dominated by tool output.
// Save the last complete offset so the next search continues this backfill.
const BACKFILL_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ROWS: usize = 100_000;
const MAX_CACHE: u64 = 4 * 1024 * 1024;

#[derive(Deserialize, Serialize, Default)]
pub(super) struct Index {
    version: u8,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    end: u64,
    boundary: String,
    rows: Vec<(u64, u32, u8)>,
    pub partial: bool,
}

#[derive(Deserialize)]
struct Record<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    message: Text<'a>,
}

#[derive(Deserialize)]
struct Text<'a> {
    role: ConversationRole,
    #[serde(borrow)]
    content: Cow<'a, str>,
}

fn parse(bytes: &[u8]) -> Option<Text<'_>> {
    let record: Record<'_> = serde_json::from_slice(bytes).ok()?;
    let msg = record.message;
    (record.kind == "message"
        && msg.role != ConversationRole::Tool
        && !msg.content.is_empty()
        && (msg.role != ConversationRole::User || super::owner_text(&msg.content)))
    .then_some(msg)
}

// Check both ends of the indexed prefix even on a cache hit. A title rewrite,
// truncate, replacement or a torn tail must not shift a saved message offset.
fn boundary(file: &mut File, end: u64) -> io::Result<String> {
    let n = end.min(4096) as usize;
    let mut bytes = vec![0; 2 * n];
    file.rewind()?;
    file.read_exact(&mut bytes[..n])?;
    file.seek(SeekFrom::Start(end - n as u64))?;
    file.read_exact(&mut bytes[n..])?;
    Ok(crate::sha256_hex(&bytes))
}

impl Index {
    fn cached(path: &Path) -> Option<Self> {
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let file = crate::sessions::open_checked(&path.canonicalize().ok()?)?;
        if file.metadata().ok()?.len() > MAX_CACHE {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(MAX_CACHE).read_to_end(&mut bytes).ok()?;
        let index: Self = serde_json::from_slice(&bytes).ok()?;
        (index.version == VERSION
            && index.rows.len() <= MAX_ROWS
            && index.rows.iter().all(|&(offset, len, _)| {
                offset > 0
                    && len > 0
                    && u64::from(len) <= MAX_LINE
                    && offset
                        .checked_add(len.into())
                        .is_some_and(|end| end <= index.end)
            }))
        .then_some(index)
    }

    pub(super) fn load(file: &mut File, path: &Path) -> io::Result<(Self, u64)> {
        let meta = file.metadata()?;
        let size = meta.len();
        let mut index = Self::cached(path)
            .filter(|i| {
                i.created == meta.created().ok()
                    && i.end <= size
                    && (size > i.end || i.modified == meta.modified().ok())
                    && boundary(file, i.end).ok().as_ref() == Some(&i.boundary)
            })
            .unwrap_or_default();
        let from = index.end;
        if from == size {
            return Ok((index, 0));
        }
        file.seek(SeekFrom::Start(from))?;
        let mut reader =
            BufReader::with_capacity(64 * 1024, file.take((size - from).min(BACKFILL_BYTES)));
        let mut line = Vec::new();
        while index.rows.len() < MAX_ROWS {
            line.clear();
            let n = (&mut reader).take(MAX_LINE).read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            let mut length = n as u64;
            if !line.ends_with(b"\n") {
                if length < MAX_LINE {
                    break;
                }
                length += reader.skip_until(b'\n')? as u64;
                index.partial = true;
            } else if let Some(msg) = parse(&line) {
                let mut flags = if msg.role == ConversationRole::User {
                    USER
                } else {
                    0
                };
                if !msg.content.is_ascii() {
                    flags |= UNICODE;
                }
                if msg.content.contains("://") || msg.content.contains("youtu") {
                    flags |= URL;
                }
                index.rows.push((index.end, n as u32, flags));
            }
            index.end += length;
        }
        index.version = VERSION;
        index.created = meta.created().ok();
        index.modified = meta.modified().ok();
        index.boundary = boundary(file, index.end)?;
        if index.end > from
            && let Ok(bytes) = serde_json::to_vec(&index)
            && bytes.len() as u64 <= MAX_CACHE
        {
            // A missing or unwritable cache never blocks recall.
            let _ = crate::disk::saves::write_kept(path, &bytes, Some(0o600), 0o700);
        }
        index.partial |= index.end < size;
        let added = index.end - from;
        Ok((index, added))
    }

    pub(super) fn messages<'a>(
        &'a self,
        file: &'a mut File,
        query: &'a super::Keywords,
        partial: &'a mut bool,
    ) -> impl Iterator<Item = (bool, String)> + 'a {
        // The three passes visit disjoint offsets. A good owner hit can
        // terminate the search before touching assistant messages.
        let mut bytes = Vec::new();
        let mut budget = 16 * 1024 * 1024u64;
        let needs_unicode = query.terms.iter().any(|s| !s.is_ascii()) && !query.youtube;
        [USER | URL, USER, 0]
            .into_iter()
            .flat_map(move |group| {
                self.rows.iter().rev().filter(move |&&(_, _, flags)| {
                    let rank = if flags & USER == 0 {
                        0
                    } else {
                        flags & (USER | URL)
                    };
                    group == rank && (!needs_unicode || flags & UNICODE != 0)
                })
            })
            .map_while(move |&(at, len, _)| {
                if u64::from(len) > budget {
                    *partial = true;
                    return None;
                }
                budget -= u64::from(len);
                // A malformed cache cannot turn a nested object inside a tool
                // result into a user message. Check both JSONL boundaries.
                bytes.resize(len as usize + 1, 0);
                if file
                    .seek(SeekFrom::Start(at - 1))
                    .and_then(|_| file.read_exact(&mut bytes))
                    .is_err()
                {
                    *partial = true;
                    return None;
                }
                if bytes.first() != Some(&b'\n') || bytes.last() != Some(&b'\n') {
                    *partial = true;
                    return Some(None);
                }
                let Some(msg) = parse(&bytes[1..]) else {
                    *partial = true;
                    return Some(None);
                };
                Some(Some((
                    msg.role == ConversationRole::User,
                    msg.content.into_owned(),
                )))
            })
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::service::recall::Keywords;
    use std::io::Write;

    #[test]
    fn legacy_rollover_backfills_once_and_only_reads_appended_complete_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("home.jsonl");
        let cache = dir.path().join("index");
        let link = r#"{"type":"message","message":{"role":"user","content":"별빛정원 https://youtu.be/Ab12Cd34Ef5"}}"#;
        let noise = r#"{"type":"message","message":{"role":"assistant","content":"최근 답변"}}"#;
        let mut source = std::io::BufWriter::new(File::create(&path).unwrap());
        let header = r#"{"type":"header"}"#;
        writeln!(source, "{header}").unwrap();
        writeln!(source, "{link}").unwrap();
        for _ in 0..4330 {
            writeln!(source, "{noise}").unwrap();
        }
        drop(source);
        let size = path.metadata().unwrap().len();
        // A stale high-water mark must never hide old prompts on first use.
        let stale = Index {
            version: 0,
            end: size,
            boundary: boundary(&mut File::open(&path).unwrap(), size).unwrap(),
            created: path.metadata().unwrap().created().ok(),
            modified: path.metadata().unwrap().modified().ok(),
            ..Default::default()
        };
        std::fs::write(&cache, serde_json::to_vec(&stale).unwrap()).unwrap();
        let load = || Index::load(&mut File::open(&path).unwrap(), &cache).unwrap();
        let start = std::time::Instant::now();
        let (index, added) = load();
        assert_eq!(added, size);
        assert_eq!(index.rows.len(), 4331);
        let disk = std::fs::read_to_string(&cache).unwrap();
        assert!(
            disk.len() < size as usize / 4 && !disk.contains("youtu") && !disk.contains("별빛")
        );
        let cold = start.elapsed();
        // Reopen with no process-local index, as after a restart.
        let start = std::time::Instant::now();
        let (index, added) = load();
        assert_eq!(added, 0);
        let query = Keywords::new("유튜브 영상");
        let mut partial = false;
        let mut file = File::open(&path).unwrap();
        let first = index
            .messages(&mut file, &query, &mut partial)
            .next()
            .unwrap();
        assert!(first.0 && query.snippet(&first.1).unwrap().1.contains("Ab12Cd34Ef5"));
        assert_eq!(
            file.stream_position().unwrap(),
            (header.len() + link.len() + 2) as u64
        );
        println!(
            "legacy {size} bytes, offsets {} bytes, cold {cold:?}, reopened {:?}",
            disk.len(),
            start.elapsed()
        );
        let mut writer = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        write!(writer, "{link}").unwrap();
        assert_eq!(load().1, 0);
        writeln!(writer).unwrap();
        let (appended, added) = load();
        assert_eq!(appended.rows.len(), 4332);
        assert_eq!(added, 1 + link.len() as u64);
        drop(writer);
        drop(file);
        std::fs::write(&path, format!("{header}\n{noise}\n")).unwrap();
        let (short, added) = load();
        assert_eq!(added, (header.len() + noise.len() + 2) as u64);
        assert_eq!(short.rows.len(), 1);
    }
}
