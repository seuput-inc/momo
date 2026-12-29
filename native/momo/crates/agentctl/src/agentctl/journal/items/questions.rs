//! The question inbox's history (schema v4, `items_v4.sql`): one row per question the owner's inbox listed on this
//! computer, written as the question stops waiting. A bot item's row commits with the change that ended its question.
//! A session's question, a tool approval and an access request are handed over by the service that held them
//! (`record_question`); one the disk refused waits in memory and goes with the next.
//!
//! Every text is masked (`crate::redact`) and cut before it is stored. The newest `HISTORY_ROWS` stay, tool approvals
//! counted apart so a run of them never pushes the owner's answers out.

use std::io;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::storage::sql;
use super::{ItemImage, ItemQuestion, ItemRecord, Items, parse_iso};
use crate::agent::BackendId;

/// Rows kept of questions and access requests, and of tool approvals.
pub const HISTORY_ROWS: i64 = 1_000;
pub const HISTORY_APPROVALS: i64 = 200;
/// Rows of one read.
pub const HISTORY_PAGE: usize = 50;
const TEXT_MAX: usize = 8_000;
const LABEL_MAX: usize = 1_000;
const OPTIONS_MAX: usize = 50;
/// Rows kept in memory while the disk refuses them.
const UNSAVED_MAX: usize = 100;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionEntry {
    /// Names the question on this computer; a read puts the store's owner id before it.
    pub key: String,
    /// `item`, `ask`, `approval` or `access`, as the inbox lists it.
    pub source: String,
    /// The bot's id: an item's or an access request's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// The chat that asked: its saved session, once it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// What runs `session`; never sent, it tells whether that session is hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<BackendId>,
    /// The item's or the session's title, or who asked for access.
    pub title: String,
    /// `access`: the connector's service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub question: ItemQuestion,
    /// `answered`, `self_decided`, `withdrawn`, `canceled` or `expired`.
    pub outcome: String,
    /// The id of the bot that decided a session's question; an item's is its own `bot`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// The answer's words, or why the question ended without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    /// The words for each of several questions asked at once, in their order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<String>,
    /// A yes or no.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_at: Option<i64>,
    /// When it stopped waiting (epoch ms).
    pub at: i64,
}

/// Words that name a secret, in a question or a form field's name. What a person types there is the session's alone.
/// A space stands for any gap or none (`api_key`, `API-Key`, `apiKey`).
const SECRET_WORDS: [&str; 31] = [
    "password",
    "passphrase",
    "passcode",
    "secret",
    "token",
    "credential",
    "api key",
    "private key",
    "access key",
    "verification code",
    "auth code",
    "authentication code",
    "security code",
    "recovery code",
    "one time code",
    "비밀 번호",
    "비번",
    "패스워드",
    "암호",
    "시크릿",
    "토큰",
    "api 키",
    "비밀 키",
    "개인 키",
    "액세스 키",
    "인증 키",
    "인증 번호",
    "인증 코드",
    "보안 번호",
    "보안 코드",
    "복구 코드",
];
/// The same as words of their own, since longer ones hold them ("footprint", "shipping").
const SECRET_NAMES: [&str; 2] = ["otp", "pin"];

/// Whether `text` asks for a secret or names one, however its words are joined.
pub fn names_secret(text: &str) -> bool {
    let text = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    SECRET_WORDS
        .iter()
        .any(|word| text.contains(word) || text.contains(&word.replace(' ', "")))
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| SECRET_NAMES.contains(&word))
}

/// The offered `options` that `said` starts with, without what was typed after them: all that is kept of the answer to
/// a question for a secret. Picks are joined by `, `, and a pick to its written words by `, ` or ` — `.
pub fn picked_only(options: &[String], said: &str) -> String {
    let mut picks: Vec<&str> = Vec::new();
    let mut rest = said.trim();
    // The longest label wins: one may hold another and a comma.
    while let Some((pick, left)) = options
        .iter()
        .map(|option| option.trim())
        .filter(|option| !option.is_empty() && !picks.contains(option))
        .filter_map(|option| {
            let left = rest.strip_prefix(option)?;
            let after = [", ", " — "].iter().find_map(|gap| left.strip_prefix(gap));
            after
                .or(left.is_empty().then_some(""))
                .map(|left| (option, left))
        })
        .max_by_key(|(option, _)| option.len())
    {
        picks.push(pick);
        rest = left.trim_start();
    }
    picks.join(", ")
}

/// What is kept of the owner's answer `said` to `question`. Several questions share one text, so a secret among them
/// keeps all of it back.
fn kept_answer(question: &ItemQuestion, said: String) -> Option<String> {
    let secret = names_secret(&question.text)
        || question
            .decisions
            .iter()
            .any(|decision| names_secret(&decision.question));
    if !secret {
        return Some(said);
    }
    let options = match question.decisions.as_slice() {
        [] => &question.options,
        [one] => &one.options,
        _ => return None,
    };
    Some(picked_only(options, &said)).filter(|picks| !picks.is_empty())
}

fn clean(text: &str, max: usize) -> String {
    let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    crate::redact::secret_lines(&lines)
        .join("\n")
        .trim()
        .chars()
        .take(max)
        .collect()
}

impl QuestionEntry {
    fn stored(&self) -> Self {
        let options = |list: &[String]| -> Vec<String> {
            list.iter()
                .take(OPTIONS_MAX)
                .map(|option| clean(option, LABEL_MAX))
                .collect()
        };
        let names = |list: &mut Vec<ItemImage>| {
            for image in list {
                image.name = clean(&image.name, LABEL_MAX);
            }
        };
        let mut row = self.clone();
        names(&mut row.question.images);
        row.title = clean(&self.title, LABEL_MAX);
        row.question.text = clean(&self.question.text, TEXT_MAX);
        row.question.options = options(&self.question.options);
        for decision in &mut row.question.decisions {
            decision.question = clean(&decision.question, TEXT_MAX);
            decision.options = options(&decision.options);
            names(&mut decision.images);
        }
        row.answer = self
            .answer
            .as_deref()
            .map(|words| clean(words, TEXT_MAX))
            .filter(|words| !words.is_empty());
        row.answers = self
            .answers
            .iter()
            .map(|words| clean(words, TEXT_MAX))
            .collect();
        row
    }
}

fn insert(db: &Connection, entry: &QuestionEntry) -> io::Result<()> {
    let row = entry.stored();
    db.execute(
        "INSERT OR REPLACE INTO question_history(key,source,bot,at,entry_json) VALUES (?1,?2,?3,?4,?5)",
        params![row.key, row.source, row.bot, row.at, serde_json::to_string(&row)?],
    )
    .map_err(sql)?;
    let (class, kept) = if row.source == "approval" {
        ("source='approval'", HISTORY_APPROVALS)
    } else {
        ("source<>'approval'", HISTORY_ROWS)
    };
    db.execute(
        &format!(
            "DELETE FROM question_history WHERE id IN (SELECT id FROM question_history WHERE {class}
             AND NOT EXISTS(SELECT 1 FROM item_move m WHERE m.pending IS NOT NULL AND question_history.key GLOB 'move:'||m.operation||':*')
             ORDER BY at DESC, id DESC LIMIT -1 OFFSET ?1)"
        ),
        [kept],
    )
    .map_err(sql)?;
    Ok(())
}

/// Saves the history row of the question `old` waited on when `new` no longer waits on it.
pub(super) fn close(db: &Connection, old: &ItemRecord, new: &ItemRecord) -> io::Result<()> {
    let Some(question) = &old.question else {
        return Ok(());
    };
    if new
        .question
        .as_ref()
        .is_some_and(|next| next.id == question.id)
    {
        return Ok(());
    }
    let added = &new.events[old.events.len()..];
    let ended = added.iter().find(|event| {
        matches!(
            event.kind.as_str(),
            "answered" | "self_decided" | "withdrawn"
        ) && event.question.is_none_or(|id| id == question.id)
    });
    let (outcome, answer) = match ended {
        Some(event) if event.kind == "answered" => (
            "answered",
            event
                .text
                .clone()
                .and_then(|said| kept_answer(question, said)),
        ),
        Some(event) => (event.kind.as_str(), event.text.clone()),
        // The bot asked something else in its place.
        None if new.question.is_some() => ("withdrawn", None),
        None => (
            "canceled",
            added
                .iter()
                .rfind(|event| event.kind == "status")
                .and_then(|event| event.note.clone()),
        ),
    };
    let asked: Option<String> = db
        .query_row(
            "SELECT json_extract(event_json,'$.at') FROM item_event WHERE id=?1 AND item=?2",
            params![question.id as i64, old.id],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)?;
    let at = ended
        .or(added.last())
        .and_then(|event| parse_iso(&event.at))
        .or_else(|| parse_iso(&new.updated_at))
        .unwrap_or(new.touched);
    insert(
        db,
        &QuestionEntry {
            key: format!("item:{}:{}", old.id, question.id),
            source: "item".to_owned(),
            bot: Some(old.bot.clone()),
            item: Some(old.id.clone()),
            number: Some(old.number),
            session: Some(old.session.clone()).filter(|session| !session.is_empty()),
            title: new.title.clone(),
            question: question.clone(),
            outcome: outcome.to_owned(),
            answer,
            asked_at: asked
                .as_deref()
                .and_then(parse_iso)
                .map(|at| at.round() as i64),
            at: at.round() as i64,
            ..Default::default()
        },
    )
}

/// Where a read goes on: before this time and row.
pub type HistoryCursor = (i64, i64);

impl Items {
    /// Keeps a question that ended outside the items. One the disk refuses goes with the next write or read.
    pub fn record_question(&mut self, entry: QuestionEntry) {
        self.unsaved_questions.push(entry);
        let over = self.unsaved_questions.len().saturating_sub(UNSAVED_MAX);
        self.unsaved_questions.drain(..over);
        self.save_questions();
    }

    fn save_questions(&mut self) {
        while let Some(entry) = self.unsaved_questions.first() {
            let saved = self.db.transaction().map_err(sql).and_then(|tx| {
                insert(&tx, entry)?;
                tx.commit().map_err(sql)
            });
            if let Err(error) = saved {
                eprintln!("[items] a question's history row is not saved yet: {error}");
                return;
            }
            self.unsaved_questions.remove(0);
        }
    }

    /// The chat at `old` lives at `new` now: its questions stay its own, so hiding or deleting it still covers them.
    pub fn move_questions(&mut self, old: &str, new: &str) -> io::Result<()> {
        for entry in &mut self.unsaved_questions {
            if entry.session.as_deref() == Some(old) {
                entry.session = Some(new.to_owned());
            }
        }
        self.db
            .execute(
                "UPDATE question_history SET entry_json=json_set(entry_json,'$.session',?2)
                 WHERE json_extract(entry_json,'$.session')=?1",
                (old, new),
            )
            .map_err(sql)?;
        Ok(())
    }

    /// The id every key of this store starts with.
    pub fn question_owner(&self) -> io::Result<String> {
        self.db
            .query_row("SELECT id FROM question_owner", [], |row| row.get(0))
            .map_err(sql)
    }

    /// Up to a page of ended questions, newest first, that `shows` lets through, and where the next page starts. A row
    /// `gone` names (its session was deleted) is dropped from the disk.
    pub fn question_history(
        &mut self,
        before: Option<HistoryCursor>,
        gone: impl Fn(&QuestionEntry) -> bool,
        shows: impl Fn(&QuestionEntry) -> bool,
    ) -> io::Result<(Vec<QuestionEntry>, Option<HistoryCursor>)> {
        self.save_questions();
        let (at, id) = before.unwrap_or((i64::MAX, i64::MAX));
        let access = self.access();
        let hidden_sessions: std::collections::HashSet<_> = self
            .items
            .iter()
            .filter(|item| access.blocked(&item.bot))
            .map(|item| item.session.as_str())
            .collect();
        let mut page = Vec::new();
        let mut cursors = Vec::new();
        let mut dropped = Vec::new();
        {
            let mut stmt = self
                .db
                .prepare(
                    "SELECT id, at, entry_json FROM question_history WHERE (at,id) < (?1,?2)
                     ORDER BY at DESC, id DESC",
                )
                .map_err(sql)?;
            let mut rows = stmt.query([at, id]).map_err(sql)?;
            while page.len() <= HISTORY_PAGE
                && let Some(row) = rows.next().map_err(sql)?
            {
                let (id, at): (i64, i64) = (row.get(0).map_err(sql)?, row.get(1).map_err(sql)?);
                let text: String = row.get(2).map_err(sql)?;
                let entry: QuestionEntry = serde_json::from_str(&text)?;
                if entry.bot.as_deref().is_some_and(|bot| access.blocked(bot))
                    || entry
                        .session
                        .as_deref()
                        .is_some_and(|session| hidden_sessions.contains(session))
                {
                    continue;
                }
                if gone(&entry) {
                    dropped.push(id);
                } else if shows(&entry) {
                    page.push(entry);
                    cursors.push((at, id));
                }
            }
        }
        for id in dropped {
            self.db
                .execute("DELETE FROM question_history WHERE id=?1", [id])
                .map_err(sql)?;
        }
        let more = page.len() > HISTORY_PAGE;
        page.truncate(HISTORY_PAGE);
        Ok((page, more.then(|| cursors[HISTORY_PAGE - 1])))
    }
}
