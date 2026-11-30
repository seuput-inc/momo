//! A bot's `MEMORY.md` kept by code, not only by the model's word (control-tools.md › Bots, items and rooms ›
//! Memory). Adapted from Orca (stablyai/orca `d75eb51c`, MIT): the line comparison and words of
//! `src/shared/bot-memory-lines.ts` and `src/main/bots/bot-memory-line-words.ts`, the record and history of
//! `bot-memory-record.ts` and `bot-memory-history.ts`, the tidy-up applied by code of `bot-memory-tidy-up-apply.ts`
//! and `bot-memory-tidy-up-draft.ts`, and the re-add guard of `bot-memory-readd-guard.ts`.
//!
//! - **Journal**: the core records MEMORY.md (`Items::memory_text`) and every change with who made it and where its
//!   words came from (`MemoryChange`): the owner's writes (`file`) at once, a chat's at the end of its turn (the bot
//!   pass sees the file differ while no chat of the bot runs a turn, and the chat whose turn ended says what started
//!   it), a tidy-up when it finishes.
//! - **Tidy-up**: the memory upkeep routine asks the bot for its changes as `momo_bot memory_tidy {changes}` (merge,
//!   replace, file into a topic, archive); the core checks them against MEMORY.md as it is, merges repeated lines
//!   itself, and writes everything: the copy in `memory/history/<stamp>.md`, the topic files and `memory/archive.md`
//!   before MEMORY.md (a line it loses is always kept somewhere), the change list `<stamp>.changes.md` the bot page
//!   reviews. The plan is kept in the items database before the first write and dropped with the last, so a restart in
//!   between finishes it once (`finish_memory_tidies`).
//! - **Re-add guard**: a chat that rewrites MEMORY.md from what it read before a tidy-up can put back a line the
//!   tidy-up moved. At its turn end a line a tidy-up removed in the last 14 days, by its words or near enough, is filed
//!   in `memory/archive.md` (`· kept out <date>`) and taken out of MEMORY.md again, unless the owner's own words in
//!   that turn ask for it. The owner's own writes are never guarded.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R};
use super::super::host::Deadline;
use super::super::types::ControlTab;
use super::bot_first_run::bot_command;
use super::bots::bot_context;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::items::{MemoryAuthor, MemoryChange};
use crate::disk::tree::write_atomic_if;

pub(crate) const MEMORY_FILE: &str = "MEMORY.md";
/// How long a line a tidy-up moved out is kept from coming back (Orca's `READD_GUARD_MS`).
pub(crate) const READD_GUARD_MS: f64 = 14.0 * 24.0 * 60.0 * 60_000.0;
/// Key-word likeness at which a line is the one a tidy-up moved (`SAME_LINE`).
const SAME_LINE: f64 = 0.8;
/// Share of a line's key words the owner's words must hold for the owner to have asked for it (`OWNER_ASKED`).
const OWNER_ASKED: f64 = 0.5;
/// The most changes one tidy-up takes.
const TIDY_CHANGES_MAX: usize = 100;
/// The longest owner's words a turn end compares.
const OWNER_WORDS_MAX: usize = 8_000;
const FACTS_MS: u64 = 10_000;

const STOPWORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "of", "to", "in", "on", "at", "for", "by", "with",
    "from", "as", "is", "are", "was", "were", "be", "been", "being", "it", "its", "this", "that",
    "these", "those", "then", "than", "so", "if", "into", "over", "under", "via", "per", "their",
    "they", "them", "our", "we", "you", "your", "i", "he", "she", "his", "her", "has", "have",
    "had", "also", "just", "there", "here", "which", "who", "what", "when", "where", "how", "all",
    "any", "each", "every", "one",
];

// ---- lines and words --------------------------------------------------------------------------------------------

/// Whether a trimmed line is no fact: a heading (`# x`, never `#123`), a table row, an HTML comment or a rule.
fn not_a_fact(plain: &str) -> bool {
    let heading = plain.starts_with('#') && {
        let hashes = plain.chars().take_while(|c| *c == '#').count();
        hashes <= 6
            && plain[hashes..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    };
    heading
        || plain.starts_with('|')
        || plain.starts_with("<!--")
        || plain
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '*' | '_' | '=' | ':' | '-'))
}

/// The fact lines of MEMORY.md, each as written (without its line end); none inside a code fence.
pub(crate) fn fact_lines(text: &str) -> Vec<&str> {
    let mut fenced = false;
    let mut out = Vec::new();
    for raw in text.lines() {
        let plain = raw.trim();
        if plain.starts_with("```") || plain.starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced || plain.is_empty() || not_a_fact(plain) {
            continue;
        }
        out.push(raw.trim_end());
    }
    out
}

/// A fact line's words: its list mark and leading date gone, white space collapsed.
pub(crate) fn fact_text(line: &str) -> String {
    let plain = line.trim();
    let body = ["- ", "* ", "+ "]
        .iter()
        .find_map(|mark| plain.strip_prefix(mark))
        .unwrap_or(plain)
        .trim();
    let dated = body.len() >= 10
        && body.as_bytes()[..10].iter().enumerate().all(|(at, b)| {
            if at == 4 || at == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    let body = if dated {
        body[10..]
            .trim_start_matches([':', '-', '\u{2013}', '\u{2014}'])
            .trim_start()
    } else {
        body
    };
    body.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The lines `after` has that `before` lacks and the reverse, each line counted as often as it occurs.
pub(crate) fn memory_change(before: &str, after: &str, by: MemoryAuthor) -> MemoryChange {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for line in fact_lines(before) {
        *left.entry(line).or_default() += 1;
    }
    let mut added = Vec::new();
    for line in fact_lines(after) {
        match left.get_mut(line) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added.push(line.to_owned()),
        }
    }
    let mut removed = Vec::new();
    for line in fact_lines(before) {
        if let Some(count) = left.get_mut(line)
            && *count > 0
        {
            *count -= 1;
            removed.push(line.to_owned());
        }
    }
    MemoryChange { by, added, removed }
}

/// Lowercase words (Orca's `lineWords`): a letter or digit, then letters, digits, `'`, `_` or `-`.
fn line_words(text: &str) -> Vec<String> {
    let lower = text.to_lowercase().replace('\u{2019}', "'");
    let mut words = Vec::new();
    let mut word = String::new();
    for c in lower.chars() {
        if c.is_alphanumeric() || (!word.is_empty() && matches!(c, '\'' | '_' | '-')) {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// A word's plain stem (`(?:'s|ing|ed|es|s)$` cut at its leftmost match), so "merged" and "merges" read alike.
fn stem(word: &str) -> String {
    let cut = ["'s", "ing", "ed", "es", "s"]
        .iter()
        .filter(|suffix| word.ends_with(*suffix))
        .map(|suffix| word.len() - suffix.len())
        .min();
    match cut {
        Some(at) if at > 0 => word[..at].to_owned(),
        _ => word.to_owned(),
    }
}

pub(crate) fn key_words(text: &str) -> BTreeSet<String> {
    line_words(text)
        .into_iter()
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .map(|word| stem(&word))
        .collect()
}

/// Jaccard likeness of two key-word sets.
fn similarity(x: &BTreeSet<String>, y: &BTreeSet<String>) -> f64 {
    if x.is_empty() || y.is_empty() {
        return 0.0;
    }
    let shared = x.intersection(y).count() as f64;
    shared / (x.len() as f64 + y.len() as f64 - shared)
}

/// How much of `line`'s key words `words` holds (1 when all); a word in a script written without spaces counts when
/// the text holds it anywhere.
pub(crate) fn coverage(line: &str, words: &str) -> f64 {
    let wanted = key_words(line);
    if wanted.is_empty() {
        let whole = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let text = words
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        return if !whole.is_empty() && text.contains(&whole) {
            1.0
        } else {
            0.0
        };
    }
    let have = key_words(words);
    let text = words.to_lowercase();
    let held = wanted
        .iter()
        .filter(|word| have.contains(*word) || (!word.is_ascii() && text.contains(word.as_str())))
        .count();
    held as f64 / wanted.len() as f64
}

/// A line's words for matching; its whole text when it has none.
fn plain(line: &str) -> String {
    let text = fact_text(line);
    let words = line_words(&text).join(" ");
    if words.is_empty() {
        text.to_lowercase()
    } else {
        words
    }
}

/// The lines of `added` a tidy-up moved out (`moved`), by their words or near enough, that `owner_words` does not ask
/// for (Orca's `linesToKeepOut`).
pub(crate) fn keep_out(added: &[String], moved: &[String], owner_words: &str) -> Vec<String> {
    if moved.is_empty() {
        return Vec::new();
    }
    let words: BTreeSet<String> = moved.iter().map(|line| plain(line)).collect();
    let moved_words: Vec<BTreeSet<String>> = moved
        .iter()
        .map(|line| key_words(&fact_text(line)))
        .collect();
    added
        .iter()
        .filter(|line| {
            let mine = key_words(&fact_text(line));
            (words.contains(&plain(line))
                || moved_words
                    .iter()
                    .any(|old| similarity(old, &mine) >= SAME_LINE))
                && coverage(&fact_text(line), owner_words) < OWNER_ASKED
        })
        .cloned()
        .collect()
}

// ---- a tidy-up --------------------------------------------------------------------------------------------------

/// One change a tidy-up asks for (`momo_bot memory_tidy {changes}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum TidyOp {
    /// Lines that say the same thing become `into`.
    Merge { lines: Vec<String>, into: String },
    /// A fact that changed: `line` becomes `with`.
    Replace { line: String, with: String },
    /// A detail moves to `memory/<topic>.md`.
    File { line: String, topic: String },
    /// A line that no longer matters moves to `memory/archive.md`.
    Archive { line: String },
}

/// One file a tidy-up writes, relative to the bot's folder: what it held when planned (None: missing) and after.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PlannedFile {
    pub path: String,
    pub before: Option<String>,
    pub after: String,
}

/// A tidy-up, checked and worked out before its first write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TidyPlan {
    pub stamp: String,
    /// MEMORY.md when planned, and after.
    pub before: String,
    pub after: String,
    /// Written in this order, MEMORY.md after them all.
    pub files: Vec<PlannedFile>,
    pub change: MemoryChange,
    /// The change list, one line each (`Merged:`, `Replaced:`, `Filed:`, `Archived:`).
    pub changes: Vec<String>,
}

fn listed(line: &str) -> String {
    let line = line.trim();
    if ["- ", "* ", "+ "].iter().any(|mark| line.starts_with(mark)) {
        line.to_owned()
    } else {
        format!("- {line}")
    }
}

fn topic_ok(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= 64
        && topic
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !matches!(topic, "archive" | "history" | "journal")
}

/// `text` with `lines` added at its end, each once.
fn appended(text: Option<&str>, title: &str, lines: &[String]) -> String {
    let mut out = match text {
        Some(text) if !text.trim().is_empty() => format!("{}\n", text.trim_end()),
        _ => format!("# {title}\n\n"),
    };
    for line in lines {
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// Works out a tidy-up of `memory` (MEMORY.md now) from `ops`, plus repeated lines merged; None when nothing changes.
/// `read` reads a file of the bot's folder now; `stamp` names the run.
pub(crate) fn plan_tidy(
    memory: &str,
    ops: &[TidyOp],
    stamp: &str,
    today: &str,
    read: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<TidyPlan>, String> {
    if ops.len() > TIDY_CHANGES_MAX {
        return Err(format!(
            "A tidy-up takes at most {TIDY_CHANGES_MAX} changes."
        ));
    }
    let lines: Vec<&str> = memory.lines().collect();
    let facts: Vec<Option<String>> = {
        let kept: BTreeSet<&str> = fact_lines(memory).into_iter().collect();
        lines
            .iter()
            .map(|line| {
                kept.contains(line.trim_end())
                    .then(|| fact_text(line).to_lowercase())
            })
            .collect()
    };
    let mut taken: Vec<Option<String>> = vec![None; lines.len()];
    let mut gone = vec![false; lines.len()];
    let mut changes = Vec::new();
    let mut archived = Vec::new();
    let mut topics: Vec<(String, Vec<String>)> = Vec::new();
    let find = |wanted: &str, used: &[bool]| -> Result<usize, String> {
        let exact = lines
            .iter()
            .enumerate()
            .position(|(at, line)| !used[at] && line.trim_end() == wanted.trim_end());
        let key = fact_text(wanted).to_lowercase();
        exact
            .or_else(|| {
                facts
                    .iter()
                    .enumerate()
                    .position(|(at, fact)| !used[at] && fact.as_deref() == Some(key.as_str()))
            })
            .ok_or_else(|| format!("\"{}\" is not a line of MEMORY.md.", wanted.trim()))
    };
    let mut used = vec![false; lines.len()];
    for op in ops {
        match op {
            TidyOp::Merge {
                lines: merged,
                into,
            } => {
                if merged.len() < 2 || into.trim().is_empty() {
                    return Err("A merge names two or more lines and what they become.".into());
                }
                let mut at = Vec::new();
                for line in merged {
                    let found = find(line, &used)?;
                    used[found] = true;
                    at.push(found);
                }
                taken[at[0]] = Some(listed(into));
                for &other in &at[1..] {
                    gone[other] = true;
                }
                changes.push(format!(
                    "Merged: {} → {}",
                    at.iter()
                        .map(|&i| lines[i].trim())
                        .collect::<Vec<_>>()
                        .join(" + "),
                    listed(into)
                ));
            }
            TidyOp::Replace { line, with } => {
                if with.trim().is_empty() {
                    return Err("A replace names the line that replaces it.".into());
                }
                let found = find(line, &used)?;
                used[found] = true;
                taken[found] = Some(listed(with));
                changes.push(format!(
                    "Replaced: {} → {}",
                    lines[found].trim(),
                    listed(with)
                ));
            }
            TidyOp::File { line, topic } => {
                if !topic_ok(topic) {
                    return Err(format!(
                        "\"{topic}\" is not a topic name (a-z, 0-9 and -; not archive, history or journal)."
                    ));
                }
                let found = find(line, &used)?;
                used[found] = true;
                gone[found] = true;
                let line = lines[found].trim().to_owned();
                match topics.iter_mut().find(|(name, _)| name == topic) {
                    Some((_, lines)) => lines.push(line.clone()),
                    None => topics.push((topic.clone(), vec![line.clone()])),
                }
                changes.push(format!("Filed: {line} → memory/{topic}.md"));
            }
            TidyOp::Archive { line } => {
                let found = find(line, &used)?;
                used[found] = true;
                gone[found] = true;
                let line = lines[found].trim().to_owned();
                archived.push(format!("{line} · archived {today}"));
                changes.push(format!("Archived: {line}"));
            }
        }
    }
    // Repeated lines the changes left: the first stays.
    let mut seen = BTreeSet::new();
    for at in 0..lines.len() {
        let Some(fact) = &facts[at] else { continue };
        if gone[at] || taken[at].is_some() {
            continue;
        }
        if !seen.insert(fact.clone()) {
            gone[at] = true;
            changes.push(format!("Merged: {} (repeated)", lines[at].trim()));
        }
    }
    if changes.is_empty() {
        return Ok(None);
    }
    let mut after: Vec<String> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if gone[at] {
            continue;
        }
        after.push(taken[at].clone().unwrap_or_else(|| (*line).to_owned()));
    }
    let mut after = after.join("\n");
    if memory.ends_with('\n') || after.is_empty() {
        after.push('\n');
    }
    let history = format!("memory/history/{stamp}.md");
    let mut files = vec![PlannedFile {
        path: history,
        before: read(&format!("memory/history/{stamp}.md")),
        after: memory.to_owned(),
    }];
    for (topic, lines) in &topics {
        let path = format!("memory/{topic}.md");
        let before = read(&path);
        files.push(PlannedFile {
            after: appended(before.as_deref(), topic, lines),
            before,
            path,
        });
    }
    if !archived.is_empty() {
        let path = "memory/archive.md".to_owned();
        let before = read(&path);
        files.push(PlannedFile {
            after: appended(before.as_deref(), "Archive", &archived),
            before,
            path,
        });
    }
    files.push(PlannedFile {
        path: format!("memory/history/{stamp}.changes.md"),
        before: None,
        after: format!("{}\n", changes.join("\n")),
    });
    let change = memory_change(
        memory,
        &after,
        MemoryAuthor {
            kind: "tidy".into(),
            stamp: Some(stamp.to_owned()),
            ..MemoryAuthor::default()
        },
    );
    Ok(Some(TidyPlan {
        stamp: stamp.to_owned(),
        before: memory.to_owned(),
        after,
        files,
        change,
        changes,
    }))
}

/// `current` with what `change` took out gone and what it put in there, for a file a chat changed meanwhile.
fn rebased(current: &str, change: &MemoryChange) -> String {
    let mut lines: Vec<String> = current.lines().map(str::to_owned).collect();
    for line in &change.removed {
        if let Some(at) = lines.iter().position(|row| row.trim_end() == line) {
            lines.remove(at);
        }
    }
    for line in &change.added {
        if !lines.iter().any(|row| row.trim_end() == line) {
            lines.push(line.clone());
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn read_at(folder: &Path, path: &str) -> Option<String> {
    std::fs::read_to_string(folder.join(path)).ok()
}

fn write_at(folder: &Path, path: &str, text: &str) -> Result<(), String> {
    write_atomic_if(&folder.join(path), text.as_bytes(), None, 0o777, &|| true)
        .map(|_| ())
        .map_err(|fault| format!("Could not write {path}: {}", fault.message))
}

/// The planned file as the plan says, whatever of it was already written: one still as planned gets its new text, one
/// someone changed meanwhile only the lines it still lacks.
fn write_planned(folder: &Path, file: &PlannedFile) -> Result<(), String> {
    let current = read_at(folder, &file.path);
    if current.as_deref() == Some(file.after.as_str()) {
        return Ok(());
    }
    let next = if current == file.before {
        file.after.clone()
    } else {
        let now = current.unwrap_or_default();
        let have: BTreeSet<&str> = now.lines().collect();
        let missing: Vec<String> = file
            .after
            .lines()
            .filter(|line| !line.trim().is_empty() && !have.contains(line))
            .map(str::to_owned)
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        appended(Some(&now), "", &missing)
    };
    write_at(folder, &file.path, &next)
}

/// The run's stamp, `YYYY-MM-DD-HHMMSS` in UTC, a letter after it while a copy of that name exists: names sort as the
/// runs ran, after the `YYYY-MM-DD-HHMM` ones the model wrote before (the bot page reads the newest).
fn tidy_stamp(folder: &Path, now: f64) -> String {
    let iso = crate::aimemory::value::iso(now.max(0.0) as u64);
    let base = format!(
        "{}-{}{}{}",
        &iso[..10],
        &iso[11..13],
        &iso[14..16],
        &iso[17..19]
    );
    let free = |name: &str| !folder.join(format!("memory/history/{name}.md")).exists();
    std::iter::once(base.clone())
        .chain(('b'..='z').map(|letter| format!("{base}{letter}")))
        .find(|name| free(name))
        .unwrap_or(base)
}

// ---- the service ------------------------------------------------------------------------------------------------

/// What a bot chat's bridge says of the turn that ended (`BotChatFacts.lastTurn`).
#[derive(Debug, Default)]
struct LastTurn {
    owner: bool,
    text: String,
    from: Option<String>,
}

impl LastTurn {
    fn of(data: Option<&Value>) -> Option<LastTurn> {
        let turn = data?.get("lastTurn")?;
        Some(LastTurn {
            owner: turn.get("owner").and_then(Value::as_bool) == Some(true),
            text: turn
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(OWNER_WORDS_MAX)
                .collect(),
            from: turn
                .get("from")
                .and_then(Value::as_str)
                .filter(|from| !from.trim().is_empty())
                .map(str::to_owned),
        })
    }
}

impl AgentControl {
    fn memory_folder(bot: &BotRecord) -> PathBuf {
        PathBuf::from(&bot.folder)
    }

    /// `momo_bot memory_tidy {bot?, changes}`: the bot's tidy-up, applied by the core.
    pub(crate) fn memory_tidy(&self, bot: &BotRecord, changes: Vec<TidyOp>) -> R<String> {
        self.finish_memory_tidies();
        let folder = Self::memory_folder(bot);
        let memory = read_at(&folder, MEMORY_FILE).unwrap_or_default();
        let now = self.now();
        let stamp = tidy_stamp(&folder, now);
        let today = crate::aimemory::value::iso(now.max(0.0) as u64)[..10].to_owned();
        let plan = plan_tidy(&memory, &changes, &stamp, &today, &|path| {
            read_at(&folder, path)
        })
        .map_err(Fail::Tool)?;
        let Some(plan) = plan else {
            return Ok(
                "Nothing to tidy: MEMORY.md has no repeated lines and no change was asked.".into(),
            );
        };
        let json = serde_json::to_string(&plan).map_err(|error| Fail::other(error.to_string()))?;
        self.items()
            .memory_tidy_begin(&bot.id, &json)
            .map_err(|error| Fail::other(format!("The tidy-up could not be kept: {error}")))?;
        self.apply_tidy(bot, &plan)?;
        Ok(format!(
            "Tidied MEMORY.md ({} change{}); the copy from before is memory/history/{}.md and the list {}.changes.md.",
            plan.changes.len(),
            if plan.changes.len() == 1 { "" } else { "s" },
            plan.stamp,
            plan.stamp
        ))
    }

    /// Writes a kept tidy-up's files, MEMORY.md last, and drops its plan with MEMORY.md recorded. Each write is as the
    /// plan says whatever was written before, so running it again after a restart writes nothing twice.
    fn apply_tidy(&self, bot: &BotRecord, plan: &TidyPlan) -> R<()> {
        let folder = Self::memory_folder(bot);
        for (written, file) in plan.files.iter().enumerate() {
            #[cfg(test)]
            if self.mem().memory_tidy_cut == Some(written) {
                return super::super::fail::fail(
                    "injected: the tidy-up stopped before its next write",
                );
            }
            let _ = written;
            write_planned(&folder, file).map_err(Fail::Tool)?;
        }
        #[cfg(test)]
        if self.mem().memory_tidy_cut == Some(plan.files.len()) {
            return super::super::fail::fail("injected: the tidy-up stopped before MEMORY.md");
        }
        let current = read_at(&folder, MEMORY_FILE).unwrap_or_default();
        let after = if current == plan.after {
            current
        } else if current == plan.before {
            plan.after.clone()
        } else {
            rebased(&current, &plan.change)
        };
        if read_at(&folder, MEMORY_FILE).as_deref() != Some(after.as_str()) {
            write_at(&folder, MEMORY_FILE, &after).map_err(Fail::Tool)?;
        }
        let recorded = self
            .items()
            .memory_text(&bot.id)
            .ok()
            .flatten()
            .unwrap_or_else(|| plan.before.clone());
        let change = memory_change(&recorded, &after, plan.change.by.clone());
        self.items()
            .memory_tidy_finish(&bot.id, &after, &change, self.now())
            .map_err(|error| {
                Fail::other(format!("The tidy-up's record could not be saved: {error}"))
            })
    }

    /// Finishes every tidy-up a restart (or a failed write) left between its plan and its last write.
    pub(crate) fn finish_memory_tidies(&self) {
        let pending = match self.items().memory_tidies() {
            Ok(pending) => pending,
            Err(error) => {
                eprintln!("[bots] unfinished tidy-ups unreadable: {error}");
                return;
            }
        };
        for (id, json) in pending {
            let Some(bot) = self.bots().find(&id).cloned() else {
                continue;
            };
            match serde_json::from_str::<TidyPlan>(&json) {
                Ok(plan) => {
                    if let Err(error) = self.apply_tidy(&bot, &plan) {
                        eprintln!("[bots] {}: tidy-up not finished: {error:?}", bot.name);
                    }
                }
                Err(error) => eprintln!("[bots] {}: tidy-up plan unreadable: {error}", bot.name),
            }
        }
    }

    /// The owner wrote `bot`'s MEMORY.md (the Bots page, Settings, an Undo): recorded as theirs at once, never guarded.
    pub(crate) fn memory_owner_wrote(&self, bot: &BotRecord, text: &str) {
        let mut items = self.items();
        let recorded = items
            .memory_text(&bot.id)
            .ok()
            .flatten()
            .unwrap_or_default();
        let change = memory_change(
            &recorded,
            text,
            MemoryAuthor {
                kind: "owner".into(),
                ..MemoryAuthor::default()
            },
        );
        if let Err(error) = items.memory_record(&bot.id, text, Some(&change), self.now()) {
            eprintln!(
                "[bots] {}: the owner's memory change not recorded: {error}",
                bot.name
            );
        }
    }

    /// `bot`'s memory history (`BotsRequest` `memoryHistory`), newest first.
    pub(crate) fn memory_history_of(&self, bot: &BotRecord) -> R<Value> {
        let mut rows = self
            .items()
            .memory_history(&bot.id, 0.0)
            .map_err(|error| Fail::other(error.to_string()))?;
        rows.reverse();
        rows.truncate(500);
        Ok(json!({ "history": rows }))
    }

    /// One look at each bot's MEMORY.md while none of its chats runs a turn: a change since the record is recorded
    /// with who made it, and lines a recent tidy-up moved out that a chat put back are kept out.
    pub(crate) async fn memory_pass(&self) {
        self.finish_memory_tidies();
        let state = self.host.state();
        let bots: Vec<BotRecord> = self.bots().all().to_vec();
        for bot in bots.iter().filter(|bot| bot.moving.is_none()) {
            let chats: Vec<&ControlTab> = state
                .tabs
                .iter()
                .filter(|tab| tab.device.is_none() && tab.cwd == bot.folder)
                .collect();
            if chats.iter().any(|tab| tab.busy) {
                continue;
            }
            let ended: Vec<&ControlTab> = {
                let mut mem = self.mem();
                chats
                    .iter()
                    .copied()
                    .filter(|tab| {
                        let run = tab.last_run.as_ref().and_then(|run| run.id);
                        mem.memory_runs.insert(tab.tab_id.clone(), run) != Some(run)
                            && run.is_some()
                    })
                    .collect()
            };
            let folder = Self::memory_folder(bot);
            let Some(now_text) = read_at(&folder, MEMORY_FILE) else {
                continue;
            };
            let recorded = match self.items().memory_text(&bot.id) {
                Ok(recorded) => recorded,
                Err(_) => continue,
            };
            let Some(recorded) = recorded else {
                // First sight: what is there is where the record starts.
                let _ = self
                    .items()
                    .memory_record(&bot.id, &now_text, None, self.now());
                continue;
            };
            if recorded == now_text {
                continue;
            }
            let writer = ended
                .iter()
                .max_by_key(|tab| tab.last_run.as_ref().and_then(|run| run.id))
                .copied();
            let (by, owner_words) = match writer {
                Some(tab) => {
                    let turn = self.last_turn(bot, tab, &state.tabs).await;
                    let source = turn.as_ref().and_then(|turn| {
                        (!turn.owner).then(|| {
                            turn.from
                                .clone()
                                .unwrap_or_else(|| "a message the owner did not type".into())
                        })
                    });
                    let words = turn
                        .filter(|turn| turn.owner)
                        .map(|turn| turn.text)
                        .unwrap_or_default();
                    (
                        MemoryAuthor {
                            kind: "chat".into(),
                            session: tab.session_path.clone(),
                            source,
                            stamp: None,
                        },
                        words,
                    )
                }
                None => (
                    MemoryAuthor {
                        kind: "outside".into(),
                        ..MemoryAuthor::default()
                    },
                    String::new(),
                ),
            };
            let guarded = by.kind == "chat";
            let change = memory_change(&recorded, &now_text, by);
            let at = self.now();
            let kept = if guarded {
                let moved: Vec<String> = self
                    .items()
                    .memory_history(&bot.id, at - READD_GUARD_MS)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|row| row.change.by.kind == "tidy")
                    .flat_map(|row| row.change.removed)
                    .collect();
                keep_out(&change.added, &moved, &owner_words)
            } else {
                Vec::new()
            };
            let final_text = if kept.is_empty() {
                now_text.clone()
            } else {
                match self.keep_lines_out(bot, &now_text, &kept, at) {
                    Some(text) => text,
                    None => now_text.clone(),
                }
            };
            let mut items = self.items();
            let saved = items
                .memory_record(&bot.id, &now_text, Some(&change), at)
                .and_then(|()| {
                    if final_text == now_text {
                        return Ok(());
                    }
                    let guard = memory_change(
                        &now_text,
                        &final_text,
                        MemoryAuthor {
                            kind: "guard".into(),
                            ..MemoryAuthor::default()
                        },
                    );
                    items.memory_record(&bot.id, &final_text, Some(&guard), at)
                });
            if let Err(error) = saved {
                eprintln!("[bots] {}: memory change not recorded: {error}", bot.name);
            }
        }
    }

    /// Files `lines` in `memory/archive.md` first (a line is never lost), then takes them out of MEMORY.md while it
    /// still holds `text`. MEMORY.md after, or None when nothing could be written.
    fn keep_lines_out(
        &self,
        bot: &BotRecord,
        text: &str,
        lines: &[String],
        at: f64,
    ) -> Option<String> {
        let folder = Self::memory_folder(bot);
        let today = &crate::aimemory::value::iso(at.max(0.0) as u64)[..10];
        let marked: Vec<String> = lines
            .iter()
            .map(|line| format!("{} · kept out {today}", line.trim_end()))
            .collect();
        let archive = read_at(&folder, "memory/archive.md");
        let filed = PlannedFile {
            path: "memory/archive.md".into(),
            after: appended(archive.as_deref(), "Archive", &marked),
            before: archive,
        };
        if let Err(error) = write_planned(&folder, &filed) {
            eprintln!("[bots] {}: kept-out lines not filed: {error}", bot.name);
            return None;
        }
        if read_at(&folder, MEMORY_FILE).as_deref() != Some(text) {
            return None;
        }
        let mut left: Vec<&str> = text.lines().collect();
        for line in lines {
            if let Some(at) = left.iter().position(|row| row.trim_end() == line) {
                left.remove(at);
            }
        }
        let mut next = left.join("\n");
        next.push('\n');
        match write_at(&folder, MEMORY_FILE, &next) {
            Ok(()) => Some(next),
            Err(error) => {
                eprintln!("[bots] {}: kept-out lines not taken out: {error}", bot.name);
                None
            }
        }
    }

    /// What the bridge of bot chat `tab` says of its last turn; None when it cannot say (another backend, an old omp).
    async fn last_turn(
        &self,
        bot: &BotRecord,
        tab: &ControlTab,
        tabs: &[ControlTab],
    ) -> Option<LastTurn> {
        let context = bot_context(bot, &self.items(), tabs, &tab.tab_id, self.now());
        let answer = self
            .host
            .command(
                &tab.tab_id,
                &bot_command(bot, context),
                Deadline::Ms(FACTS_MS),
            )
            .await
            .ok()?;
        answer
            .success
            .then(|| LastTurn::of(answer.data.as_ref()))
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_are_list_lines_and_plain_lines_outside_fences_and_headings() {
        let text =
            "# Memory\n\n- one\n* two\nthree\n---\n```\n- not a fact\n```\n| a | b |\n<!-- x -->\n";
        assert_eq!(fact_lines(text), ["- one", "* two", "three"]);
        assert_eq!(
            fact_text("- 2026-11-30: Owner  likes tea"),
            "Owner likes tea"
        );
        assert_eq!(fact_text("#12 is a fact"), "#12 is a fact");
    }

    #[test]
    fn a_change_counts_each_line_as_often_as_it_occurs() {
        let change = memory_change("- a\n- a\n- b\n", "- a\n- c\n", MemoryAuthor::default());
        assert_eq!(change.added, ["- c"]);
        assert_eq!(change.removed, ["- a", "- b"]);
    }

    #[test]
    fn words_stem_and_cover_as_orcas_do() {
        assert_eq!(stem("merges"), "merg");
        assert_eq!(stem("merged"), "merg");
        assert_eq!(stem("boss's"), "boss");
        assert_eq!(stem("s"), "s");
        assert_eq!(
            key_words("The owner's CI runs on main"),
            ["ci", "main", "owner", "run"]
                .into_iter()
                .map(String::from)
                .collect()
        );
        assert_eq!(
            coverage("CI runs on main", "please remember the CI runs on main"),
            1.0
        );
        assert_eq!(coverage("CI runs on main", "thanks"), 0.0);
        assert_eq!(
            coverage("고양이 이름은 나비", "고양이 이름은 나비라고 기억해"),
            1.0
        );
    }

    #[test]
    fn a_moved_line_is_kept_out_unless_the_owner_asks_for_it() {
        let moved = vec!["- The staging server is at old-host".to_owned()];
        let added = vec![
            "- the staging server is at old-host".to_owned(),
            "- The staging servers are at old-host".to_owned(),
            "- Deploys go out on Fridays".to_owned(),
        ];
        assert_eq!(keep_out(&added, &moved, ""), added[..2].to_vec());
        assert!(
            keep_out(
                &added,
                &moved,
                "Remember again: the staging server is at old-host"
            )
            .is_empty()
        );
        assert!(keep_out(&added, &[], "").is_empty());
    }

    #[test]
    fn a_tidy_plan_merges_replaces_files_archives_and_drops_repeats() {
        let memory = "# Memory\n- tea at 3\n- Tea at 3\n- repo is o/r\n- deploy on fri\n- old fact\n- detail x\n";
        let ops = vec![
            TidyOp::Replace {
                line: "deploy on fri".into(),
                with: "deploy on mon".into(),
            },
            TidyOp::File {
                line: "- detail x".into(),
                topic: "repos".into(),
            },
            TidyOp::Archive {
                line: "- old fact".into(),
            },
        ];
        let plan = plan_tidy(memory, &ops, "2026-12-01-0300", "2026-12-01", &|_| None)
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.after,
            "# Memory\n- tea at 3\n- repo is o/r\n- deploy on mon\n"
        );
        let paths: Vec<&str> = plan.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "memory/history/2026-12-01-0300.md",
                "memory/repos.md",
                "memory/archive.md",
                "memory/history/2026-12-01-0300.changes.md"
            ]
        );
        assert_eq!(
            plan.files[2].after,
            "# Archive\n\n- old fact · archived 2026-12-01\n"
        );
        assert_eq!(plan.changes.len(), 4);
        assert!(
            plan.changes[3].starts_with("Merged: - Tea at 3"),
            "{:?}",
            plan.changes
        );
        assert_eq!(plan.change.removed.len(), 4);
        assert_eq!(plan.change.added, ["- deploy on mon"]);
        assert!(
            plan_tidy(
                memory,
                &[TidyOp::Archive {
                    line: "nope".into()
                }],
                "s",
                "d",
                &|_| None
            )
            .is_err()
        );
        assert!(
            plan_tidy(
                memory,
                &[TidyOp::File {
                    line: "- old fact".into(),
                    topic: "archive".into()
                }],
                "s",
                "d",
                &|_| None
            )
            .is_err()
        );
        assert_eq!(plan_tidy("- a\n- b\n", &[], "s", "d", &|_| None), Ok(None));
    }
}
