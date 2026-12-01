//! A bot's `MEMORY.md` kept by code, not only by the model's word (control-tools.md › Bots, items and rooms ›
//! Memory). Adapted from Orca (stablyai/orca `d75eb51c`, MIT): the lines and words of `src/shared/bot-memory-lines.ts`
//! and `src/main/bots/bot-memory-line-words.ts`, the line kinds of `src/shared/bot-memory-line-kinds.ts`, the record and
//! history of `bot-memory-record.ts` and `bot-memory-history.ts`, the tidy-up ops and their checks of
//! `bot-memory-ops.ts`, `bot-memory-tidy-up-apply.ts` and `bot-memory-tidy-up-draft.ts`, and the re-add guard of
//! `bot-memory-readd-guard.ts`.
//!
//! - **Record and journal**: this launch keeps each bot's MEMORY.md as last seen in the process only
//!   (`Mem::memory_known`); on disk only the history rows (`Items::memory_append`, masked). The owner's writes are
//!   recorded at once; a chat's at the end of its turn (the bot pass sees the file differ while no chat of the bot runs a
//!   turn): one chat whose turn ended is named with where its words came from, several are recorded as several, none
//!   as `outside`.
//! - **Tidy-up**: the memory upkeep routine asks the bot for `momo_bot memory_tidy {changes}`: `merge` (lines that say
//!   the same thing; the one it keeps stays word for word, the rest go to the archive), `archive` and `file` (to a
//!   topic). As Orca's ops, a change that names the owner's rules, an undated line, a line stated more than once or a
//!   secret-looking one is skipped, and one run takes out at most a quarter of the facts; no change writes new words.
//!   The core writes the topic files and `memory/archive.md` first (lines already there are not added twice) and
//!   MEMORY.md last, each only while it still holds what was read (checked again right before the rename, its
//!   permission bits kept), trying again from the file as it is when it changed meanwhile. A quit between writes
//!   loses no line: MEMORY.md still holds it and the next run finishes without filing it twice. No copy is kept.
//! - **Re-add guard**: a chat that rewrites MEMORY.md from what it read before a tidy-up can put back a line the
//!   tidy-up moved. At its turn end a line a tidy-up removed in the last 14 days, by its words or near enough, is filed
//!   in `memory/archive.md` (`· kept out <date>`) and taken out of MEMORY.md again, unless the owner's own typed words
//!   in that turn ask for it. The owner's own writes are never guarded. A guard that cannot write tries again next pass.
//! - Every file is read and written inside the bot's folder only (`bot_files::inside`): a link is never followed.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::Deadline;
use super::super::types::ControlTab;
use super::bot_files::{read_text, replace_text};
use super::bot_first_run::bot_command;
use super::bots::bot_context;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::items::{MemoryAuthor, MemoryChange};

pub(crate) const MEMORY_FILE: &str = "MEMORY.md";
const ARCHIVE_FILE: &str = "memory/archive.md";
/// How long a line a tidy-up moved out is kept from coming back (Orca's `READD_GUARD_MS`).
pub(crate) const READD_GUARD_MS: f64 = 14.0 * 24.0 * 60.0 * 60_000.0;
/// Key-word likeness at which a line is the one a tidy-up moved (`SAME_LINE`).
const SAME_LINE: f64 = 0.8;
/// Share of a line's key words the owner's words must hold for the owner to have asked for it (`OWNER_ASKED`).
const OWNER_ASKED: f64 = 0.5;
/// Share of the facts one tidy-up may take out by merge or archive (Orca's `TIDY_UP_OPS_MAX_LOSS`).
const MAX_LOSS: f64 = 0.25;
/// The most changes one tidy-up takes.
const TIDY_CHANGES_MAX: usize = 100;
/// Times a tidy-up starts over when MEMORY.md changed while it ran (Orca's `REWRITE_ATTEMPTS`).
const ATTEMPTS: usize = 3;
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

// ---- lines ------------------------------------------------------------------------------------------------------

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

/// One fact line of MEMORY.md, by its place: a line in a code fence is never one, whatever it says.
#[derive(Clone, Debug)]
pub(crate) struct Fact<'a> {
    pub index: usize,
    /// The line as written, without its line end.
    pub raw: &'a str,
    /// `YYYY-MM-DD` when the line starts with one.
    pub date: Option<&'a str>,
    /// Its words: list mark and date gone, white space collapsed.
    pub text: String,
}

/// The facts of MEMORY.md by place.
pub(crate) fn facts(text: &str) -> Vec<Fact<'_>> {
    // The open fence: its character and length (CommonMark: it closes on a line of the same character, at least as
    // long, with nothing after it; a shorter or other fence inside is part of the block).
    let mut open: Option<(char, usize)> = None;
    let mut out = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let plain = raw.trim();
        if let Some(mark) = ['`', '~'].into_iter().find(|mark| plain.starts_with(*mark)) {
            let run = plain.chars().take_while(|c| *c == mark).count();
            if run >= 3 {
                match open {
                    None => {
                        open = Some((mark, run));
                        continue;
                    }
                    Some((at, len))
                        if at == mark && run >= len && plain[run..].trim().is_empty() =>
                    {
                        open = None;
                        continue;
                    }
                    Some(_) => {}
                }
            }
        }
        if open.is_some() || plain.is_empty() || not_a_fact(plain) {
            continue;
        }
        let (date, text) = fact_parts(raw);
        out.push(Fact {
            index,
            raw: raw.trim_end(),
            date,
            text,
        });
    }
    out
}

/// A fact line's date and words.
fn fact_parts(line: &str) -> (Option<&str>, String) {
    let plain = line.trim();
    let body = ["- ", "* ", "+ "]
        .iter()
        .find_map(|mark| plain.strip_prefix(mark))
        .unwrap_or(plain)
        .trim();
    let dated = body.len() >= 10
        && body.is_char_boundary(10)
        && body.as_bytes()[..10].iter().enumerate().all(|(at, b)| {
            if at == 4 || at == 7 {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    let (date, words) = if dated {
        (
            Some(&body[..10]),
            body[10..]
                .trim_start_matches([':', '-', '\u{2013}', '\u{2014}'])
                .trim_start(),
        )
    } else {
        (None, body)
    };
    (date, words.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub(crate) fn fact_text(line: &str) -> String {
    fact_parts(line).1
}

/// The fact lines `after` has that `before` lacks and the reverse, each counted as often as it occurs, with the line
/// each removed one followed in `before` (its anchor for an Undo).
pub(crate) fn memory_change(before: &str, after: &str, by: MemoryAuthor) -> MemoryChange {
    let mut left: HashMap<&str, usize> = HashMap::new();
    for fact in facts(before) {
        *left.entry(fact.raw).or_default() += 1;
    }
    let mut added = Vec::new();
    for fact in facts(after) {
        match left.get_mut(fact.raw) {
            Some(count) if *count > 0 => *count -= 1,
            _ => added.push(fact.raw.to_owned()),
        }
    }
    let lines: Vec<&str> = before.lines().collect();
    let mut removed = Vec::new();
    let mut anchors = Vec::new();
    for fact in facts(before) {
        if let Some(count) = left.get_mut(fact.raw)
            && *count > 0
        {
            *count -= 1;
            removed.push(fact.raw.to_owned());
            anchors.push(
                lines[..fact.index]
                    .iter()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .map(|line| line.trim_end().to_owned())
                    .unwrap_or_default(),
            );
        }
    }
    MemoryChange {
        added,
        removed,
        anchors,
        ..MemoryChange::by(by)
    }
}

// ---- words ------------------------------------------------------------------------------------------------------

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

fn plain(line: &str) -> String {
    let text = fact_text(line);
    let words = line_words(&text).join(" ");
    if words.is_empty() {
        text.to_lowercase()
    } else {
        words
    }
}

/// Words of a request to keep or restore something in memory. Words the owner pasted (a line of an old chat, unquoted)
/// look like typed words, so the line's own words alone never count as asking for it.
const MEMORY_ASKS: &[&str] = &[
    "remember",
    "restore",
    "keep",
    "put back",
    "put it back",
    "add back",
    "add it back",
    "bring back",
    "re-add",
    "undo",
    "memory",
    "기억",
    "복원",
    "되돌",
    "다시 넣",
    "다시 추가",
    "남겨",
    "유지",
    "메모리",
    "살려",
];

fn asks_for_memory(owner_words: &str) -> bool {
    let words = owner_words.to_lowercase();
    MEMORY_ASKS.iter().any(|ask| words.contains(ask))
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
                && !(asks_for_memory(owner_words)
                    && coverage(&fact_text(line), owner_words) >= OWNER_ASKED)
        })
        .cloned()
        .collect()
}

// ---- the owner's lines (Orca's `bot-memory-line-kinds.ts`) -------------------------------------------------------

/// Whether `text` holds `phrase` as whole words.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let mut from = 0;
    while let Some(at) = text[from..].find(phrase) {
        let start = from + at;
        let end = start + phrase.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        if !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric) {
            return true;
        }
        from = start + phrase.len().max(1);
    }
    false
}

const STANDING: &[&str] = &[
    "always",
    "never",
    "from now on",
    "don't",
    "don\u{2019}t",
    "dont",
    "do not",
    "stop",
    "must",
    "only",
    "instead of",
];

/// A line's kind by its first word (`Rule:`, `Prefers:`, `Decided:`, `Lesson:`, `Fact:`); None when untyped.
fn line_kind(text: &str) -> Option<&'static str> {
    let lower = text.trim().to_lowercase();
    let word: String = lower
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let kind = match word.as_str() {
        "rule" => "rule",
        "prefers" => "preference",
        "decided" => "decision",
        "lesson" => "lesson",
        "fact" => "fact",
        _ => return None,
    };
    let rest = lower[word.len()..].trim_start();
    let rest = match rest.strip_prefix('(') {
        Some(scoped) => scoped.split_once(')').map(|(_, rest)| rest.trim_start())?,
        None => rest,
    };
    rest.starts_with(':').then_some(kind)
}

/// A line consolidation may only change with the owner's words (Orca's `isProtectedBotMemoryLine`): the owner's
/// kinds, a line marked as an owner rule, one opening a clause with a standing word, or an untyped line with one.
pub(crate) fn protected_line(text: &str) -> bool {
    let kind = line_kind(text);
    if matches!(kind, Some("rule" | "preference" | "decision")) {
        return true;
    }
    let lower = text.to_lowercase();
    let marked = [
        "owner rule",
        "from now on",
        "going forward",
        "for all future",
        "instead of",
        "owner said",
        "owner says",
        "owner wants",
        "owner prefers",
        "owner decided",
    ]
    .iter()
    .any(|mark| has_phrase(&lower, mark))
        || (has_phrase(&lower, "use") && has_phrase(&lower, "instead"));
    let opening = lower
        .split([':', ';', '.', '!', '?', ',', '(', '\u{2013}', '\u{2014}'])
        .flat_map(|clause| clause.split(" - "))
        .any(|clause| {
            let clause = clause.trim_start().trim_start_matches(['*', '_']);
            let clause = clause
                .strip_prefix("please")
                .map(|rest| rest.trim_start_matches(['*', '_']).trim_start())
                .unwrap_or(clause);
            [
                "always",
                "never",
                "don't",
                "don\u{2019}t",
                "dont",
                "do not",
                "must",
                "only",
                "stop",
                "from now on",
            ]
            .iter()
            .any(|word| {
                clause.starts_with(word)
                    && !clause[word.len()..]
                        .chars()
                        .next()
                        .is_some_and(char::is_alphanumeric)
            })
        });
    marked || opening || (kind.is_none() && STANDING.iter().any(|word| has_phrase(&lower, word)))
}

// ---- a tidy-up --------------------------------------------------------------------------------------------------

/// One change a tidy-up asks for (`momo_bot memory_tidy {changes}`; Orca's ops). Lines are named as MEMORY.md writes
/// them. No change writes new words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum TidyOp {
    /// Lines that say the same thing: `keep` (one of them) stays word for word, the others go to the archive.
    Merge { lines: Vec<String>, keep: String },
    /// A line that no longer matters goes to `memory/archive.md`.
    Archive { line: String },
    /// A detail moves to `memory/<topic>.md`.
    File { line: String, topic: String },
}

/// A tidy-up worked out against MEMORY.md as read.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TidyPlan {
    pub after: String,
    /// Lines appended to a file of the folder, by its path.
    pub files: Vec<(String, Vec<String>)>,
    pub change: MemoryChange,
    /// Why each skipped change was skipped.
    pub skipped: Vec<String>,
}

fn topic_ok(topic: &str) -> bool {
    !topic.is_empty()
        && topic.len() <= 64
        && topic
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !matches!(topic, "archive" | "history" | "journal")
}

type Skipped = Vec<String>;

/// Works out a tidy-up of `memory` from `ops` (Orca's `checkTidyUpOps`): a change it cannot make is skipped with its
/// reason, never the run. The plan when any change applies, and the reasons of the skipped ones.
pub(crate) fn plan_tidy(
    memory: &str,
    ops: &[TidyOp],
    stamp: &str,
    today: &str,
) -> Result<(Option<TidyPlan>, Skipped), String> {
    if ops.len() > TIDY_CHANGES_MAX {
        return Err(format!(
            "A tidy-up takes at most {TIDY_CHANGES_MAX} changes."
        ));
    }
    let lines: Vec<&str> = memory.lines().collect();
    let all = facts(memory);
    let key = |fact: &Fact| fact.text.to_lowercase();
    let group = |fact: &Fact| -> Vec<usize> {
        all.iter()
            .filter(|other| key(other) == key(fact))
            .map(|other| other.index)
            .collect()
    };
    let above = |index: usize| -> Option<&str> {
        lines[..index]
            .iter()
            .rev()
            .find(|line| !line.trim().is_empty())
            .copied()
    };
    let secretish = |fact: &Fact| {
        crate::redact::secret_like(fact.raw) != fact.raw
            || above(fact.index).is_some_and(|line| crate::redact::secret_like(line) != line)
    };
    let loss_cap = ((all.len() as f64 * MAX_LOSS).floor() as usize).max(1);
    let mut lost = 0;
    let mut used: BTreeSet<usize> = BTreeSet::new();
    let mut gone: BTreeSet<usize> = BTreeSet::new();
    let mut archived: Vec<String> = Vec::new();
    let mut topics: Vec<(String, Vec<String>)> = Vec::new();
    let mut notes = Vec::new();
    let mut skipped = Vec::new();
    // The facts a change names, or why it may not touch them.
    let named = |wanted: &[String], used: &BTreeSet<usize>| -> Result<Vec<&Fact>, String> {
        let mut picked: Vec<&Fact> = Vec::new();
        for line in wanted {
            let exact = all.iter().find(|fact| fact.raw.trim() == line.trim());
            let words = fact_text(line).to_lowercase();
            let Some(found) = exact.or_else(|| all.iter().find(|fact| key(fact) == words)) else {
                return Err("names a line MEMORY.md no longer has".into());
            };
            if picked.iter().any(|other| other.index == found.index) {
                return Err("names a line twice".into());
            }
            picked.push(found);
        }
        for fact in &picked {
            let members = group(fact);
            if members.iter().any(|index| used.contains(index)) {
                return Err("names a line an earlier change took".into());
            }
            if all
                .iter()
                .filter(|other| members.contains(&other.index))
                .any(|other| other.date.is_none() || protected_line(&other.text))
            {
                return Err(
                    "names your owner's rule or an undated line, which only your owner changes"
                        .into(),
                );
            }
            if members.len() > 1 {
                return Err(
                    "names a line MEMORY.md states more than once; only your owner tidies those"
                        .into(),
                );
            }
            if secretish(fact) {
                return Err(
                    "names a line that looks like a secret, or sits under one; only your owner moves it"
                        .into(),
                );
            }
        }
        Ok(picked)
    };
    for op in ops {
        let outcome: Result<(), String> = match op {
            TidyOp::Archive { line } => {
                named(std::slice::from_ref(line), &used).and_then(|found| {
                    if lost + found.len() > loss_cap {
                        return Err("takes out more lines than one tidy-up may".into());
                    }
                    for fact in found {
                        used.insert(fact.index);
                        gone.insert(fact.index);
                        archived.push(format!("{} · archived {today}", fact.raw.trim()));
                        notes.push(format!("Archived: {}", fact.raw.trim()));
                        lost += 1;
                    }
                    Ok(())
                })
            }
            TidyOp::File { line, topic } => {
                if topic_ok(topic) {
                    named(std::slice::from_ref(line), &used).map(|found| {
                        for fact in found {
                            used.insert(fact.index);
                            gone.insert(fact.index);
                            let raw = fact.raw.trim().to_owned();
                            notes.push(format!("Filed: {raw} → memory/{topic}.md"));
                            match topics.iter_mut().find(|(name, _)| name == topic) {
                                Some((_, lines)) => lines.push(raw),
                                None => topics.push((topic.clone(), vec![raw])),
                            }
                        }
                    })
                } else {
                    Err(format!(
                        "names a topic Momo can't write (\"{topic}\": a-z, 0-9 and -; not archive, history or journal)"
                    ))
                }
            }
            TidyOp::Merge {
                lines: merged,
                keep,
            } => {
                if merged.len() < 2 {
                    Err("merges fewer than two lines".into())
                } else {
                    named(merged, &used).and_then(|found| {
                        let wanted = fact_text(keep).to_lowercase();
                        let kept = found
                            .iter()
                            .find(|fact| fact.raw.trim() == keep.trim() || key(fact) == wanted)
                            .ok_or_else(|| "keeps a line it doesn't name".to_owned())?;
                        let going: Vec<&&Fact> =
                            found.iter().filter(|fact| key(fact) != key(kept)).collect();
                        if going.is_empty() {
                            return Err("merges fewer than two different lines".into());
                        }
                        if lost + going.len() > loss_cap {
                            return Err("takes out more lines than one tidy-up may".into());
                        }
                        used.insert(kept.index);
                        for fact in &going {
                            used.insert(fact.index);
                            gone.insert(fact.index);
                            archived.push(format!(
                                "{} · merged into “{}” {today}",
                                fact.raw.trim(),
                                kept.raw.trim()
                            ));
                            lost += 1;
                        }
                        notes.push(format!(
                            "Merged: {} → {}",
                            going
                                .iter()
                                .map(|fact| fact.raw.trim())
                                .collect::<Vec<_>>()
                                .join(" + "),
                            kept.raw.trim()
                        ));
                        Ok(())
                    })
                }
            }
        };
        if let Err(why) = outcome {
            skipped.push(why);
        }
    }
    if gone.is_empty() {
        return Ok((None, skipped));
    }
    let kept_lines: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !gone.contains(index))
        .map(|(_, line)| *line)
        .collect();
    let mut after = kept_lines.join("\n");
    if memory.ends_with('\n') || after.is_empty() {
        after.push('\n');
    }
    let mut files: Vec<(String, Vec<String>)> = topics
        .into_iter()
        .map(|(topic, lines)| (format!("memory/{topic}.md"), lines))
        .collect();
    if !archived.is_empty() {
        files.push((ARCHIVE_FILE.to_owned(), archived));
    }
    let mut change = memory_change(
        memory,
        &after,
        MemoryAuthor {
            kind: "tidy".into(),
            stamp: Some(stamp.to_owned()),
            ..MemoryAuthor::default()
        },
    );
    change.notes = notes;
    Ok((
        Some(TidyPlan {
            after,
            files,
            change,
            skipped: skipped.clone(),
        }),
        skipped,
    ))
}

/// `line` without the mark the code adds when it files one (` · archived <date>`, ` · kept out <date>`,
/// ` · merged into “…” <date>`); any other ` · ` is the line's own words.
fn unmarked(line: &str) -> &str {
    let line = line.trim_end();
    if let Some((head, mark)) = line.rsplit_once(" · ") {
        let dated = mark.len() >= 10
            && mark.is_char_boundary(mark.len() - 10)
            && is_date(&mark[mark.len() - 10..]);
        let ours = mark.starts_with("archived ")
            || mark.starts_with("kept out ")
            || mark.starts_with("merged into “");
        if dated && ours {
            return head.trim_end();
        }
    }
    line
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// `text` with `lines` added at its end, each only when the file does not hold it yet (Orca's `tidyUpFileText`: a line
/// already filed, with or without its mark, is not filed again); None when nothing is new.
fn appended(text: Option<&str>, title: &str, lines: &[String]) -> Option<String> {
    let unmarked = |line: &str| unmarked(line).to_owned();
    let mut seen: BTreeSet<String> = text.unwrap_or("").lines().map(unmarked).collect();
    let fresh: Vec<&String> = lines
        .iter()
        .filter(|line| seen.insert(unmarked(line)))
        .collect();
    if fresh.is_empty() {
        return None;
    }
    let mut out = match text {
        Some(text) if !text.trim().is_empty() => format!("{}\n", text.trim_end()),
        _ => format!("# {title}\n\n"),
    };
    for line in fresh {
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

/// Appends `lines` to `rel` of the folder, only while it holds what was read, trying again from what is there.
fn file_lines(folder: &Path, rel: &str, title: &str, lines: &[String]) -> R<()> {
    for _ in 0..ATTEMPTS {
        let now = read_text(folder, rel)?;
        let Some(next) = appended(now.as_deref(), title, lines) else {
            return Ok(());
        };
        if replace_text(folder, rel, now.as_deref(), &next)? {
            return Ok(());
        }
    }
    fail(format!("{rel} kept changing; nothing was filed."))
}

/// The run's stamp: when it ran, `YYYY-MM-DD-HHMMSS` in UTC.
fn tidy_stamp(now: f64) -> String {
    let iso = crate::aimemory::value::iso(now.max(0.0) as u64);
    format!(
        "{}-{}{}{}",
        &iso[..10],
        &iso[11..13],
        &iso[14..16],
        &iso[17..19]
    )
}

// ---- the service ------------------------------------------------------------------------------------------------

/// What a bot chat says of the turn that ended (`BotChatFacts.lastTurn`).
#[derive(Debug, Default)]
struct LastTurn {
    owner: bool,
    text: String,
    from: Option<String>,
    /// The turn ran a tool that named MEMORY.md (the bridge's `wroteMemory`).
    wrote_memory: bool,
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
            wrote_memory: turn.get("wroteMemory").and_then(Value::as_bool) == Some(true),
        })
    }
}

impl AgentControl {
    fn memory_folder(bot: &BotRecord) -> PathBuf {
        PathBuf::from(&bot.folder)
    }

    /// Records `change` in `bot`'s history; a history that cannot be written never fails the change it records.
    fn memory_note(&self, bot: &BotRecord, change: &MemoryChange) {
        if let Err(error) = self.items().memory_append(&bot.id, change, self.now()) {
            eprintln!("[bots] {}: memory history not written: {error}", bot.name);
        }
    }

    /// `momo_bot memory_tidy {changes}`: the bot's tidy-up, checked and written by the core.
    pub(crate) fn memory_tidy(&self, bot: &BotRecord, changes: Vec<TidyOp>) -> R<String> {
        let _queue = self
            .memory_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let folder = Self::memory_folder(bot);
        let now = self.now();
        let stamp = tidy_stamp(now);
        let today = crate::aimemory::value::iso(now.max(0.0) as u64)[..10].to_owned();
        #[cfg(test)]
        let mut writes = 0usize;
        for _ in 0..ATTEMPTS {
            let memory = read_text(&folder, MEMORY_FILE)?.unwrap_or_default();
            let (plan, skipped) =
                plan_tidy(&memory, &changes, &stamp, &today).map_err(Fail::Tool)?;
            let Some(plan) = plan else {
                return Ok(match skipped.as_slice() {
                    [] => "Nothing to tidy: no change was asked.".to_owned(),
                    _ => format!("Nothing changed. Skipped: {}.", skipped.join("; ")),
                });
            };
            // The lines MEMORY.md loses go where they belong first, so a quit between writes loses none.
            for (rel, lines) in &plan.files {
                #[cfg(test)]
                {
                    if self.mem().memory_tidy_cut == Some(writes) {
                        return fail("injected: the tidy-up stopped before its next write");
                    }
                    writes += 1;
                }
                let title = if rel == ARCHIVE_FILE {
                    "Archive"
                } else {
                    rel.trim_start_matches("memory/").trim_end_matches(".md")
                };
                file_lines(&folder, rel, title, lines)?;
            }
            #[cfg(test)]
            if self.mem().memory_tidy_cut == Some(writes) {
                return fail("injected: the tidy-up stopped before MEMORY.md");
            }
            #[cfg(test)]
            if let Some((path, text)) = self.mem().memory_tidy_race.take() {
                std::fs::write(path, text).unwrap();
            }
            if !replace_text(&folder, MEMORY_FILE, Some(&memory), &plan.after)? {
                // Changed meanwhile: start over from the file as it is.
                continue;
            }
            self.memory_note(bot, &plan.change);
            self.mem()
                .memory_known
                .insert(bot.id.clone(), plan.after.clone());
            let applied = plan.change.notes.len();
            let mut text = format!(
                "Tidied MEMORY.md ({applied} change{}); your owner reviews it on your page.",
                if applied == 1 { "" } else { "s" }
            );
            if !plan.skipped.is_empty() {
                text.push_str(&format!(" Skipped: {}.", plan.skipped.join("; ")));
            }
            text.push_str(" End with NO_REPLY.");
            return Ok(text);
        }
        fail("MEMORY.md kept changing while it was tidied; it was left as it is.")
    }

    /// The owner reads or writes one of `bot`'s files through the Bots page (`BotsRequest` `file`): a write of
    /// MEMORY.md is recorded as theirs at once and never guarded. The answer of the request.
    pub(crate) fn memory_owner_file(&self, bot: &BotRecord, request: &Value) -> R<Value> {
        let _queue = self
            .memory_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let folder = Self::memory_folder(bot);
        let memory = request["file"] == MEMORY_FILE && request.get("content").is_some();
        let before = if memory {
            read_text(&folder, MEMORY_FILE)?
        } else {
            None
        };
        let answer = super::bot_files::file_request(&folder, request)?;
        if memory
            && answer.get("changed").is_none()
            && let Some(after) = answer["content"].as_str()
        {
            let change = memory_change(
                before.as_deref().unwrap_or(""),
                after,
                MemoryAuthor {
                    kind: "owner".into(),
                    ..MemoryAuthor::default()
                },
            );
            self.memory_note(bot, &change);
            self.mem()
                .memory_known
                .insert(bot.id.clone(), after.to_owned());
        }
        Ok(answer)
    }

    /// `bot`'s memory history (`BotsRequest` `memoryHistory`), newest first: masked, 90 days, 1,000 rows.
    pub(crate) fn memory_history_of(&self, bot: &BotRecord) -> R<Value> {
        let rows = self
            .items()
            .memory_history(&bot.id, self.now())
            .map_err(|error| Fail::other(error.to_string()))?;
        Ok(json!({ "history": rows }))
    }

    /// One look at each bot's MEMORY.md while none of its chats runs a turn: a change since this launch last knew it is
    /// recorded with who made it, and lines a recent tidy-up moved out that one chat put back are kept out.
    pub(crate) async fn memory_pass(&self) {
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
            // The chats whose turn ended since their changes were last taken; taken only once recorded.
            let runs: Vec<(String, Option<u64>)> = chats
                .iter()
                .map(|tab| {
                    (
                        tab.tab_id.clone(),
                        tab.last_run.as_ref().and_then(|run| run.id),
                    )
                })
                .collect();
            let ended: Vec<&ControlTab> = {
                let mem = self.mem();
                chats
                    .iter()
                    .copied()
                    .filter(|tab| {
                        let run = tab.last_run.as_ref().and_then(|run| run.id);
                        run.is_some() && mem.memory_runs.get(&tab.tab_id) != Some(&run)
                    })
                    .collect()
            };
            let take_runs = |me: &AgentControl| {
                let mut mem = me.mem();
                for (tab, run) in &runs {
                    mem.memory_runs.insert(tab.clone(), *run);
                }
            };
            let folder = Self::memory_folder(bot);
            let now_text = match read_text(&folder, MEMORY_FILE) {
                Ok(text) => text.unwrap_or_default(),
                Err(error) => {
                    eprintln!(
                        "[bots] {}: MEMORY.md not read: {}",
                        bot.name,
                        error.message()
                    );
                    continue;
                }
            };
            let known = self.mem().memory_known.get(&bot.id).cloned();
            let Some(known) = known else {
                // First sight this launch: what is there is where the record starts.
                self.mem().memory_known.insert(bot.id.clone(), now_text);
                take_runs(self);
                continue;
            };
            if known == now_text {
                take_runs(self);
                continue;
            }
            // One chat's turn ended: its words. Several: none is the owner's own word for all of it.
            // The guard below takes lines out again only when the change is the chat's for sure: one chat's turn
            // ended and it wrote MEMORY.md. Otherwise (an outside editor, several chats, a backend that cannot say)
            // whose change it is is not known, and nothing is taken out.
            let mut wrote = false;
            let (by, owner_words) = match ended.as_slice() {
                [tab] => {
                    let turn = self.last_turn(bot, tab, &state.tabs).await;
                    wrote = turn.as_ref().is_some_and(|turn| turn.wrote_memory);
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
                [] => (
                    MemoryAuthor {
                        kind: "outside".into(),
                        ..MemoryAuthor::default()
                    },
                    String::new(),
                ),
                _ => (
                    MemoryAuthor {
                        kind: "chat".into(),
                        source: Some(format!("{} chats whose turns ended together", ended.len())),
                        ..MemoryAuthor::default()
                    },
                    String::new(),
                ),
            };
            let guarded = by.kind == "chat" && wrote;
            let change = memory_change(&known, &now_text, by);
            let at = self.now();
            let kept = if guarded {
                let moved: Vec<String> = self
                    .items()
                    .memory_history(&bot.id, at)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|row| row.change.by.kind == "tidy" && row.at >= at - READD_GUARD_MS)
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
                    // Not written (the archive could not take them, or the file changed): the change waits for the
                    // next pass, with the chats that made it.
                    None => continue,
                }
            };
            self.memory_note(bot, &change);
            if final_text != now_text {
                let guard = memory_change(
                    &now_text,
                    &final_text,
                    MemoryAuthor {
                        kind: "guard".into(),
                        ..MemoryAuthor::default()
                    },
                );
                self.memory_note(bot, &guard);
            }
            self.mem().memory_known.insert(bot.id.clone(), final_text);
            take_runs(self);
        }
    }

    /// Files `lines` in `memory/archive.md` first (a line is never lost), then takes them out of MEMORY.md while it
    /// still holds `text`. MEMORY.md after, or None when either could not be written.
    fn keep_lines_out(
        &self,
        bot: &BotRecord,
        text: &str,
        lines: &[String],
        at: f64,
    ) -> Option<String> {
        let _queue = self
            .memory_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let folder = Self::memory_folder(bot);
        let today = &crate::aimemory::value::iso(at.max(0.0) as u64)[..10];
        let marked: Vec<String> = lines
            .iter()
            .map(|line| format!("{} · kept out {today}", line.trim_end()))
            .collect();
        if let Err(error) = file_lines(&folder, ARCHIVE_FILE, "Archive", &marked) {
            eprintln!(
                "[bots] {}: kept-out lines not filed: {}",
                bot.name,
                error.message()
            );
            return None;
        }
        let mut gone: BTreeSet<usize> = BTreeSet::new();
        let all = facts(text);
        for line in lines {
            if let Some(fact) = all
                .iter()
                .find(|fact| fact.raw == line.as_str() && !gone.contains(&fact.index))
            {
                gone.insert(fact.index);
            }
        }
        let left: Vec<&str> = text
            .lines()
            .enumerate()
            .filter(|(index, _)| !gone.contains(index))
            .map(|(_, line)| line)
            .collect();
        let mut next = left.join("\n");
        if text.ends_with('\n') || next.is_empty() {
            next.push('\n');
        }
        match replace_text(&folder, MEMORY_FILE, Some(text), &next) {
            Ok(true) => Some(next),
            Ok(false) => None,
            Err(error) => {
                eprintln!(
                    "[bots] {}: kept-out lines not taken out: {}",
                    bot.name,
                    error.message()
                );
                None
            }
        }
    }

    /// What the bot chat `tab` says of its last turn; None when it cannot say.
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
        let text = "# Memory\n\n- one\n* two\nthree\n---\n```\n- one\n```\n| a | b |\n<!-- x -->\n";
        let all: Vec<&str> = facts(text).iter().map(|fact| fact.raw).collect();
        assert_eq!(all, ["- one", "* two", "three"]);
        assert_eq!(
            fact_text("- 2026-11-30: Owner  likes tea"),
            "Owner likes tea"
        );
        assert_eq!(fact_text("#12 is a fact"), "#12 is a fact");
        // A line in a fence is never a fact, even with a fact's words: a change never counts it.
        let change = memory_change(text, "# Memory\n", MemoryAuthor::default());
        assert_eq!(change.removed, ["- one", "* two", "three"]);
    }

    #[test]
    fn a_change_counts_each_line_as_often_as_it_occurs_and_anchors_each_removal() {
        let change = memory_change("- a\n- a\n- b\n", "- a\n- c\n", MemoryAuthor::default());
        assert_eq!(change.added, ["- c"]);
        assert_eq!(change.removed, ["- a", "- b"]);
        // The first of the repeated lines is the one taken out: it was first in the file.
        assert_eq!(change.anchors, ["", "- a"]);
    }

    #[test]
    fn words_stem_and_cover_as_orcas_do() {
        assert_eq!(stem("merges"), "merg");
        assert_eq!(stem("merged"), "merg");
        assert_eq!(stem("boss's"), "boss");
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
    fn the_owners_lines_read_as_orcas_do() {
        for line in [
            "Rule: deploy only on Mondays",
            "Prefers (momo): short replies",
            "Never merge while CI is red",
            "PR #4417 pending: never merge",
            "Use pnpm instead of npm",
            "the owner said to keep the logs",
            "Don't touch prod",
        ] {
            assert!(protected_line(line), "{line}");
        }
        for line in [
            "Fact: CI never went green on Friday",
            "The repo is o/r",
            "Lesson: tests first saved a day",
        ] {
            assert!(!protected_line(line), "{line}");
        }
    }

    /// Re-review B3: two facts of one day whose words differ only after a middle dot are two lines, both filed.
    #[test]
    fn lines_that_differ_after_a_middle_dot_are_both_filed() {
        let lines = [
            "- 2026-11-01 Deploy · Mac".to_owned(),
            "- 2026-11-01 Deploy · Windows".to_owned(),
        ];
        let filed = appended(None, "Builds", &lines).unwrap();
        assert!(
            filed.contains("Deploy · Mac") && filed.contains("Deploy · Windows"),
            "{filed}"
        );
        // Only the marks the code adds are read past.
        assert!(
            appended(
                Some(&filed),
                "Builds",
                &["- 2026-11-01 Deploy · Mac · archived 2026-12-01".into()]
            )
            .is_none()
        );
        assert!(
            appended(
                Some(&filed),
                "Builds",
                &["- 2026-11-01 Deploy · Linux".into()]
            )
            .is_some()
        );
    }

    /// Re-review B8: a fence closes only on a fence of its own character at least as long; a shorter one inside is
    /// part of the example, and the lines after it are still in the example.
    #[test]
    fn a_longer_fence_holds_a_shorter_one_and_its_lines_are_not_facts() {
        let text = "- 2026-11-01 kept\n````md\n```sh\nrun it\n```\n- 2026-11-03 example line\n````\n~~~\n```\n- 2026-11-04 in tildes\n~~~\n- 2026-11-05 after\n";
        let all: Vec<&str> = facts(text).iter().map(|fact| fact.raw).collect();
        assert_eq!(all, ["- 2026-11-01 kept", "- 2026-11-05 after"]);
    }

    /// Re-review B7: words the owner pasted look like typed words; the line comes back only when the owner's words
    /// also ask to keep or restore it.
    #[test]
    fn the_owners_words_bring_a_line_back_only_when_they_ask_for_it() {
        let moved = vec!["- 2026-11-01 staging endpoint retired".to_owned()];
        let added = moved.clone();
        assert_eq!(
            keep_out(
                &added,
                &moved,
                "staging endpoint retired\nwhat does this mean?"
            ),
            added
        );
        assert!(keep_out(&added, &moved, "please put back: staging endpoint retired").is_empty());
        assert!(
            keep_out(
                &added,
                &moved,
                "staging endpoint retired 이거 다시 기억해 줘"
            )
            .is_empty()
        );
    }

    #[test]
    fn a_moved_line_is_kept_out_unless_the_owner_asks_for_it() {
        let moved = vec!["- 2026-11-01 The staging server is at old-host".to_owned()];
        let added = vec![
            "- 2026-11-01 the staging server is at old-host".to_owned(),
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
    }

    #[test]
    fn a_tidy_plan_skips_what_only_the_owner_changes_and_caps_its_loss() {
        let memory = "# Memory\n- Rule: deploy on Mondays\n- undated fact\n- 2026-11-01 tea at 3\n- 2026-11-02 Tea at 3\n- 2026-11-03 repo is o/r\n- 2026-11-04 old fact\n- 2026-11-05 detail x\n- 2026-11-06 a\n- 2026-11-07 b\n- 2026-11-08 token=abcdef123\n```\n- 2026-11-04 old fact\n```\n";
        let op_archive = |line: &str| TidyOp::Archive { line: line.into() };
        let (plan, skipped) = plan_tidy(
            memory,
            &[
                op_archive("- Rule: deploy on Mondays"),
                op_archive("- undated fact"),
                op_archive("- 2026-11-08 token=abcdef123"),
                op_archive("- 2026-11-04 old fact"),
                TidyOp::File {
                    line: "- 2026-11-05 detail x".into(),
                    topic: "repos".into(),
                },
                TidyOp::Merge {
                    lines: vec!["- 2026-11-06 a".into(), "- 2026-11-07 b".into()],
                    keep: "- 2026-11-06 a".into(),
                },
                op_archive("- 2026-11-03 repo is o/r"),
                op_archive("- nope"),
            ],
            "2026-12-01-030000",
            "2026-12-01",
        )
        .unwrap();
        let plan = plan.unwrap();
        assert!(
            skipped[0].contains("owner's rule or an undated line"),
            "{skipped:?}"
        );
        assert!(
            skipped[1].contains("owner's rule or an undated line"),
            "{skipped:?}"
        );
        assert!(skipped[2].contains("looks like a secret"), "{skipped:?}");
        // Ten facts: a quarter is two lines out by archive and merge; the third is over the cap.
        assert!(
            skipped[3].contains("more lines than one tidy-up may"),
            "{skipped:?}"
        );
        assert!(skipped[4].contains("no longer has"), "{skipped:?}");
        assert!(
            plan.after.contains("```\n- 2026-11-04 old fact\n```"),
            "the fenced example stays"
        );
        assert!(!plan.after.contains("detail x") && !plan.after.contains("- 2026-11-07 b"));
        assert!(
            plan.after.contains("- 2026-11-06 a")
                && plan.after.contains("- Rule: deploy on Mondays")
        );
        assert_eq!(plan.change.notes.len(), 3);
        // A line stated twice is left for the owner; an empty request changes nothing.
        let (twice, why) =
            plan_tidy(memory, &[op_archive("- 2026-11-01 tea at 3")], "s", "d").unwrap();
        assert!(
            twice.is_none() && why[0].contains("more than once"),
            "{why:?}"
        );
        assert_eq!(plan_tidy(memory, &[], "s", "d").unwrap().0, None);
    }

    #[test]
    fn a_filed_line_is_not_filed_twice() {
        let once = appended(None, "Archive", &["- x · archived 2026-12-01".into()]).unwrap();
        assert_eq!(
            appended(
                Some(&once),
                "Archive",
                &["- x · kept out 2026-12-02".into()]
            ),
            None
        );
    }
}
