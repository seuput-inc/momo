//! A saved omp session's header and newest rows, read here for a pick. Through stock's reader in the Bun helper
//! (`resources/gui-bridge/stock-helper/sessions.ts` `sessions.row`, `sessions.tail`) the first pick after a start
//! waited for the helper to boot and a pick during a scan for its event loop, and each parsed the whole journal to show
//! its end (#1009).
//!
//! This is a copy of the part of stock those rows need: `parseTitleSlotFromContent` (session-title-slot),
//! `resolveSessionLeafId` (session-entries) and `loadSessionMessagesReadOnly` (session-loader: `buildSessionContext`
//! with `transcript` and `collapseCompactedHistory`). It answers only for a journal it knows in every line it reads.
//! `None` is for everything else, a refusal included, and the caller asks stock. `stored/cases.json` holds what stock
//! answers for the same journals (`scripts/tooling/stored-tail-stock.test.ts` asks the installed omp).
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};

use super::tail::{Newest, drop_pictures};

/// Stock's `CURRENT_SESSION_VERSION`. An older journal is migrated by stock, a newer one may say things in new ways.
const VERSION: u64 = 3;
/// As much of a header as stock reads (`readSessionHeaderPrefix`).
const HEAD: u64 = 64 * 1024;
const FIRST_READ: u64 = 256 * 1024;
const WIDEST_READ: u64 = 8 * 1024 * 1024;
/// The longest line held whole. A row past it, which only shows its end anyway, is stock's.
const LONGEST_LINE: usize = 32 * 1024 * 1024;
/// As much of the journal as the rows a compaction kept may take while the start of their turn is looked for.
const MOST_KEPT: usize = 32 * 1024 * 1024;
/// Entries that settle something and show nothing.
const SILENT: [&str; 13] = [
    "credential_pin",
    "label",
    "mode_change",
    "model_change",
    "model_preset",
    "model_usage",
    "reset_boundary",
    "sampling_change",
    "service_tier_change",
    "session_init",
    "thinking_level_change",
    "title_change",
    "ttsr_injection",
];

pub(super) struct Header {
    pub(super) id: String,
    /// Empty when the session names no folder, as in stock's row.
    pub(super) cwd: String,
    version: Option<u64>,
    /// Where the entries start.
    end: u64,
}

/// What the session at `path` says of itself; `root` is the sessions folder it has to lie in.
pub(super) fn header(root: &Path, path: &Path) -> Option<Header> {
    let (mut file, len) = open(root, path)?;
    read_header(&mut file, len).ok().flatten()
}

/// FX22 needs only the cwd of each saved session, even when no stock helper can run.
/// Walk the same depths as the watcher, never following a link. An absent store is normal
/// on a CLI-only desktop. Other I/O failures must not free a folder for reuse.
pub(super) fn worktree_folders(root: &Path, folders: &mut HashSet<String>) -> io::Result<()> {
    fn visit(dir: &Path, depth: usize, folders: &mut HashSet<String>) -> io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() && depth > 1 && !entry.file_name().as_encoded_bytes().starts_with(b".")
            {
                visit(&entry.path(), depth - 1, folders)?;
            } else if kind.is_file() && entry.file_name().as_encoded_bytes().ends_with(b".jsonl") {
                let mut file = super::search::try_open_checked(&entry.path())?;
                let len = file.metadata()?.len();
                if let Some(header) = read_header(&mut file, len)?
                    && !header.cwd.is_empty()
                {
                    folders.insert(header.cwd);
                }
            }
        }
        Ok(())
    }
    match root.canonicalize() {
        Ok(root) => visit(&root, super::rules::SESSION_FILE_SEGMENTS, folders),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// The newest rows of the session at `path` within [`Newest`]'s bounds, read from its end up.
pub(super) fn tail(root: &Path, path: &Path) -> Option<Vec<Value>> {
    let (mut file, len) = open(root, path)?;
    let header = read_header(&mut file, len).ok()??;
    if header.version != Some(VERSION) {
        return None;
    }
    rows(Lines {
        file,
        start: len,
        floor: header.end,
        held: Vec::new(),
        read: FIRST_READ,
    })
}

/// The helper refuses a link in the file's own place too (`resolveSessionPathWithinRoot`).
fn open(root: &Path, path: &Path) -> Option<(File, u64)> {
    if path.symlink_metadata().ok()?.is_symlink() {
        return None;
    }
    let (file, meta) = super::search::open_journal(&root.canonicalize().ok()?, path)?;
    Some((file, meta.len()))
}

fn read_header(file: &mut File, len: u64) -> io::Result<Option<Header>> {
    let mut input = BufReader::new(file.take(HEAD));
    let mut end = 0;
    let mut line = || -> io::Result<Option<Value>> {
        let mut bytes = Vec::new();
        end += input.read_until(b'\n', &mut bytes)? as u64;
        Ok((bytes.ends_with(b"\n") || end == len)
            .then(|| serde_json::from_slice(&bytes).ok())
            .flatten())
    };
    let Some(mut entry) = line()? else {
        return Ok(None);
    };
    if entry["type"] == "title" {
        let known = entry["v"] == 1
            && ["title", "updatedAt", "pad"]
                .iter()
                .all(|key| entry[key].is_string())
            && matches!(
                entry.get("source").map(Value::as_str),
                None | Some(Some("auto" | "user"))
            );
        if !known {
            return Ok(None);
        }
        let Some(session) = line()? else {
            return Ok(None);
        };
        entry = session;
    }
    Ok(session_header(entry, end))
}

fn session_header(entry: Value, end: u64) -> Option<Header> {
    if entry["type"] != "session" {
        return None;
    }
    let cwd = match entry.get("cwd") {
        None => "",
        Some(cwd) => cwd.as_str()?,
    };
    Some(Header {
        id: entry["id"].as_str().filter(|id| !id.is_empty())?.to_owned(),
        cwd: cwd.to_owned(),
        version: entry["version"].as_u64(),
        end,
    })
}

/// The entries of a journal, last one first.
struct Lines {
    file: File,
    /// Where `held`, the part read and not yet handed out, starts.
    start: u64,
    floor: u64,
    held: Vec<u8>,
    read: u64,
}

impl Lines {
    fn above(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let line = if let Some(at) = self.held.iter().rposition(|byte| *byte == b'\n') {
                let line = self.held.split_off(at + 1);
                self.held.truncate(at);
                line
            } else if self.start == self.floor {
                if self.held.is_empty() {
                    return Ok(None);
                }
                std::mem::take(&mut self.held)
            } else if self.held.len() > LONGEST_LINE {
                return Err(io::ErrorKind::FileTooLarge.into());
            } else {
                // Each read is twice the last one: a row of many megabytes is not searched again for every piece of it.
                let size = self.read.min(self.start - self.floor);
                self.read = (self.read * 2).min(WIDEST_READ);
                self.start -= size;
                self.file.seek(SeekFrom::Start(self.start))?;
                let mut held = Vec::new();
                (&mut self.file).take(size).read_to_end(&mut held)?;
                if held.len() as u64 != size {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                held.append(&mut self.held);
                self.held = held;
                continue;
            };
            // Also the row that ends at a line break or at the start of the file: the read that reached it may have
            // brought in more than a row may hold.
            if line.len() > LONGEST_LINE {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            if !line.iter().all(u8::is_ascii_whitespace) {
                return Ok(Some(line));
            }
        }
    }
}

/// How an entry hangs in the session's tree.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    #[serde(rename = "type")]
    kind: String,
    id: String,
    #[serde(default)]
    parent_id: Option<String>,
    /// The leaf an entry beside the branch restores; `null` when it leaves none.
    #[serde(default, deserialize_with = "given")]
    active_leaf_id: Option<Option<String>>,
}

fn given<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<String>>, D::Error> {
    Option::deserialize(value).map(Some)
}

/// What a compaction kept of the rows above it, newest first.
struct Kept {
    first: String,
    rows: Vec<Value>,
    /// How long their lines were ([`MOST_KEPT`]).
    size: usize,
    /// The rows from the topmost turn's start on. The rest of a turn cut in two stays out.
    from_turn: Option<usize>,
}

impl Kept {
    fn add_to(mut self, newest: &mut Newest) {
        self.rows.truncate(self.from_turn.unwrap_or(usize::MAX));
        for row in self.rows {
            if !newest.push(row) {
                break;
            }
        }
    }
}

/// The tool calls met on the way up, by whether a result of theirs was. An id can be used again: stock pairs a call with
/// a result anywhere on the branch, one above it too.
#[derive(Default)]
struct Calls {
    answered: HashSet<String>,
    /// Shown as calls with no result, which only the rest of the branch can confirm.
    open: HashSet<String>,
}

fn rows(mut lines: Lines) -> Option<Vec<Value>> {
    let mut newest = Newest::default();
    let mut calls = Calls::default();
    // No room for another row: what lies above was not read.
    let mut full = false;
    let mut passed = HashSet::new();
    let mut kept: Option<Kept> = None;
    let mut wanted: Option<String> = None;
    let mut found = false;
    while let Some(line) = lines.above().ok()? {
        let link: Link = serde_json::from_slice(&line).ok()?;
        // Stock names the entries of a journal that has no ids.
        if link.id.is_empty() {
            return None;
        }
        if passed.is_empty() {
            wanted = match link.active_leaf_id {
                None => Some(link.id.clone()),
                Some(None) => return Some(Vec::new()),
                Some(leaf) => leaf,
            };
        }
        let on_path = wanted.as_ref() == Some(&link.id);
        // An id written twice, or a parent below its child: stock looks both up in the whole file.
        if !passed.insert(link.id.clone())
            || on_path
                && link
                    .parent_id
                    .as_ref()
                    .is_some_and(|id| passed.contains(id))
        {
            return None;
        }
        if !on_path {
            continue;
        }
        found = true;
        let entry: Map<String, Value> = serde_json::from_slice(&line).ok()?;
        match (link.kind.as_str(), &mut kept) {
            // A `/clear`: the conversation starts below it.
            ("reset_boundary", None) => break,
            ("compaction", None) => {
                let first = entry.get("firstKeptEntryId")?.as_str()?.to_owned();
                full = !newest.push(summary(&entry)?);
                if full || first.is_empty() {
                    break;
                }
                kept = Some(Kept {
                    first,
                    rows: Vec::new(),
                    size: 0,
                    from_turn: None,
                });
            }
            ("compaction", Some(_)) => {}
            (kind, None) => {
                if let Some(row) = row(kind, entry, &mut calls)?
                    && !newest.push(row)
                {
                    full = true;
                    break;
                }
            }
            (kind, Some(kept)) => {
                kept.size += line.len();
                if kept.size > MOST_KEPT {
                    return None;
                }
                let turn = starts_turn(kind, &entry);
                kept.rows.extend(row(kind, entry, &mut calls)?);
                if turn {
                    kept.from_turn = Some(kept.rows.len());
                }
            }
        }
        if kept.as_ref().is_some_and(|kept| kept.first == link.id) {
            kept.take()?.add_to(&mut newest);
            break;
        }
        // The root, or a parent the file no longer holds, once the rest is read. What a compaction names and the
        // branch does not hold, it did not keep.
        wanted = link.parent_id.filter(|id| !id.is_empty());
        if wanted.is_none() {
            break;
        }
    }
    let settled = !full || calls.open.is_empty();
    (settled && (found || passed.is_empty())).then(|| newest.rows())
}

/// The message an entry shows, if any (`appendMessage` in stock's `buildBranchContext`).
fn row(kind: &str, mut entry: Map<String, Value>, calls: &mut Calls) -> Option<Option<Value>> {
    let mut row = match kind {
        "message" => {
            let mut message = entry.remove("message")?;
            match message["role"].as_str()? {
                "toolResult" => {
                    let id = message["toolCallId"].as_str()?;
                    if calls.open.contains(id) {
                        return None;
                    }
                    calls.answered.insert(id.to_owned());
                }
                "assistant" => without_unanswered(&mut message, calls)?,
                _ => {}
            }
            message
        }
        "custom_message" => custom(entry)?,
        "branch_summary" => {
            let summary = entry.get("summary")?.as_str()?;
            if summary.is_empty() {
                return Some(None);
            }
            json!({"role":"branchSummary","summary":summary,"fromId":entry.get("fromId")?,
                "timestamp":time(&entry)?})
        }
        // Stock shows the marker one of these may carry.
        "custom" if entry.get("customType")? == "shake-delta-v1" => {
            return entry.get("data")?.get("marker").is_none().then_some(None);
        }
        "custom" => return Some(None),
        kind => return SILENT.contains(&kind).then_some(None),
    };
    drop_pictures(&mut row);
    // Stock puts the stored bytes back in the other places a row can name them.
    (!names_blob(&row)).then_some(Some(row))
}

fn names_blob(value: &Value) -> bool {
    match value {
        Value::String(text) => text.starts_with("blob:sha256:"),
        Value::Array(items) => items.iter().any(names_blob),
        Value::Object(fields) => fields.values().any(names_blob),
        _ => false,
    }
}

/// Stock drops a call with no result on the branch, and then what signed the reply's reasoning.
fn without_unanswered(message: &mut Value, calls: &mut Calls) -> Option<()> {
    let content = message["content"].as_array_mut()?;
    let mut count = 0;
    for block in content.iter().filter(|block| block["type"] == "toolCall") {
        let id = block["id"].as_str()?;
        if !calls.answered.contains(id) {
            calls.open.insert(id.to_owned());
            count += 1;
        }
    }
    let unanswered = |block: &Value| {
        block["type"] == "toolCall"
            && !block["id"]
                .as_str()
                .is_some_and(|id| calls.answered.contains(id))
    };
    if count > 0 {
        content.retain(|block| !unanswered(block) && block["type"] != "redactedThinking");
        for block in content {
            if block["type"] == "thinking" {
                block.as_object_mut()?.remove("thinkingSignature");
            }
        }
        message["strippedToolCalls"] = json!(count);
    }
    Some(())
}

/// Stock's `customMessageEntryMessage`, of an entry as stock writes one.
fn custom(mut entry: Map<String, Value>) -> Option<Value> {
    let kind = entry.get("customType")?.as_str()?;
    // The marker of an idle compaction joins the summary above it.
    if kind.is_empty() || kind == "idle-compaction-marker" {
        return None;
    }
    let content = entry.get("content")?;
    if !(content.is_string() || content.is_array()) || !entry.get("display")?.is_boolean() {
        return None;
    }
    if !matches!(
        entry.get("attribution").map(Value::as_str),
        None | Some(Some("user" | "agent"))
    ) {
        return None;
    }
    let timestamp = time(&entry)?;
    let excluded = entry.get("excludeFromContext") == Some(&Value::Bool(true));
    let mut message = json!({"role":"custom"});
    for key in ["customType", "content", "display", "details", "attribution"] {
        if let Some(value) = entry.remove(key) {
            message[key] = value;
        }
    }
    if excluded {
        message["excludeFromContext"] = json!(true);
    }
    message["timestamp"] = timestamp;
    Some(message)
}

/// Stock's `createCompactionSummaryMessage` as the collapsed transcript has it: without the archive's pictures and the
/// history kept for the provider.
fn summary(entry: &Map<String, Value>) -> Option<Value> {
    // Its summary carries a time taken from the first row it kept.
    if entry
        .get("preserveData")
        .is_some_and(|kept| kept.get("anthropicCompaction").is_some())
    {
        return None;
    }
    let mut message = json!({"role":"compactionSummary","summary":entry.get("summary")?.as_str()?});
    entry.get("tokensBefore")?.as_f64()?;
    for key in [
        "shortSummary",
        "tokensBefore",
        "tokensAfter",
        "method",
        "idle",
        "warning",
    ] {
        if let Some(value) = entry.get(key) {
            message[key] = value.clone();
        }
    }
    message["timestamp"] = time(entry)?;
    (!names_blob(&message)).then_some(message)
}

/// Where the rows a compaction kept may begin (stock's `isTurnStartEntry`, with a custom message only when a person's
/// request is one: `isUserTurnInitiator`).
fn starts_turn(kind: &str, entry: &Map<String, Value>) -> bool {
    let excluded = |value: Option<&Value>| value == Some(&Value::Bool(true));
    match kind {
        "branch_summary" => true,
        "message" => entry.get("message").is_some_and(|message| {
            !excluded(message.get("excludeFromContext"))
                && matches!(
                    message["role"].as_str(),
                    Some("user" | "bashExecution" | "pythonExecution")
                )
        }),
        "custom_message" => {
            !excluded(entry.get("excludeFromContext"))
                && entry.get("attribution").is_some_and(|by| by == "user")
                && matches!(
                    entry.get("customType").and_then(Value::as_str),
                    Some("skill-prompt" | "collab-prompt" | "btw-inject")
                )
        }
        _ => false,
    }
}

/// An entry's time, written by `toISOString`, in milliseconds.
fn time(entry: &Map<String, Value>) -> Option<Value> {
    let text = entry.get("timestamp")?.as_str()?;
    if text.len() != 24 || !text.ends_with('Z') {
        return None;
    }
    #[allow(clippy::cast_possible_truncation)]
    momo_base::clock::parse_iso(text).map(|ms| json!(ms.round() as i64))
}

#[cfg(test)]
#[path = "stored/tests.rs"]
mod tests;
