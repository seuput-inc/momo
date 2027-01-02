//! A bot's items (`momo_item` from a bot's chat, the owner's `BotsRequest` `item`): what the bot works on and what
//! it needs from its owner (Orca's bot items, re-implemented; control-tools.md › Bots, items and rooms).
//!
//! - The owner's change raises `version`, records an event and is mailed once to the item's chat, named
//!   `item-<id>-v<version>` (a repeat of one change is one mail). An answer to the item's question starts a turn there
//!   (the chat is reached as a routine's wake-up reaches it); any other change is a quiet note kept until the chat
//!   opens. A change that changes nothing, a snooze alone (the item keeps its status), or one to an item that is gone
//!   mails nothing and asks nothing. Several items changed at once (`ids`) are one mail per chat.
//! - Changes, grouped mail and the request's result commit together. A resend returns the original outcome,
//!   even for a no-op or a `question_changed` refusal. A replaced question is never answered.
//! - Every event says what it was: a status its old status and note, an edit its field before and after, a linked
//!   session's report (`worker`) its first line (Orca's `BotItemActivityList.tsx`).
//! - Read when listed: `stale` (Orca's `isBotItemStale`: Needs you untouched for its bot's `staleDays`, In progress or
//!   Waiting with no live linked session for as long, Planned for three times that; never while snoozed), each linked
//!   session's `state`, and `limitUntil` (every live linked session waits for a usage limit: the earliest reset).
//! - A closed item adds one line to `<bot folder>/memory/journal/YYYY-MM.md`.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::a2ui::snapshot_files;
use super::super::fail::{Fail, R, fail};
use super::super::host::HostState;
use super::super::ptc::{self, OpStatus};
use super::super::sessions::queue::item_starts;
use super::super::text::check_invocation;
use super::super::types::ReportCheck;
use super::super::types::{ControlTab, DeviceState, ItemArgs, StoredWork, TabStatus};
use super::super::util::{Flight, join};
use super::auto::same_worker_session;
use super::bots::new_id;
use super::skills::episode;
use crate::agentctl::journal::bots::{BotRecord, Bots};
use crate::agentctl::journal::items::{
    DECISIONS_MAX, IMAGES_MAX, ItemDecision, ItemImage, ItemLink, ItemMeter, ItemQuestion,
    ItemRecord, ItemStage, ItemWait, ItemWork, Items, STATUSES, is_open, parse_iso,
};
use crate::agentctl::journal::items::{EvidenceSource, EvidenceStatus, ItemEvidence};
use crate::agentctl::rules::mail::{Mail, MailKind, mail_text};
use crate::agentctl::rules::pickup::{WorkerResult, parse_worker_result};
use crate::aimemory::value::iso;
use crate::relock::Relock;
use momo_checks::check::{Receipt, Receipts};

/// An item's title, at most.
pub const TITLE_MAX: usize = 200;
/// An item's description, at most.
pub const DESCRIPTION_MAX: usize = 20_000;
/// A comment, a note or a question, at most.
pub const TEXT_MAX: usize = 8_000;
/// What a Waiting item waits on, at most: one line (Orca's `BOT_ITEM_LIMITS.wait`).
pub const WAIT_MAX: usize = 200;
/// One question of several, at most (Orca's `BOT_ITEM_ASK_LIMITS.prompt`).
const DECISION_MAX: usize = 500;
/// Quick replies one question takes, at most.
const OPTIONS_MAX: usize = 8;
/// The owner's answer named a question the bot has since replaced (`BotsState.refused`).
pub const QUESTION_CHANGED: &str = "question_changed";

/// The peer's quota receipt and the item journal must agree on what counts
/// as the same answer, including long ids and Unicode whitespace.
pub fn item_request_key(request: &Value) -> Option<String> {
    request["requestId"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(|id| cut(id, 200))
}

// `mailCommand.content` in src/main/local/agent-control.ts counts UTF-16 code units.
const MAIL_UNITS_MAX: usize = 200_000;
const MAIL_TOO_LONG: &str =
    "The grouped item notification is too long. Select fewer items or shorten the note.";

const DAY_MS: f64 = 24.0 * 60.0 * 60_000.0;
/// Planned items wait this many times longer before they read as stale (Orca's `BOT_ITEM_PLANNED_STALE_FACTOR`).
const PLANNED_STALE_FACTOR: f64 = 3.0;

fn too_long(what: &str, text: &str, max: usize) -> R<()> {
    if text.chars().count() > max {
        return fail(format!("{what} is at most {max} characters."));
    }
    Ok(())
}

fn cut(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// An ask as plain words (Orca's `botItemAskText`): the words around it, then each question and its quick replies.
pub(super) fn ask_words(context: &str, decisions: &[ItemDecision]) -> String {
    let several = decisions.len() > 1;
    let parts = decisions.iter().enumerate().map(|(at, decision)| {
        let head = if several {
            format!("{}. {}", at + 1, decision.question)
        } else {
            decision.question.clone()
        };
        let options = decision.options.iter().enumerate().map(|(index, option)| {
            let recommended = if decision.recommended == Some(index as u32) {
                " (recommended)"
            } else {
                ""
            };
            format!("   - {option}{recommended}")
        });
        std::iter::once(head)
            .chain(options)
            .collect::<Vec<_>>()
            .join("\n")
    });
    std::iter::once(context.trim().to_owned())
        .filter(|context| !context.is_empty())
        .chain(parts)
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl AgentControl {
    /// Read the authority record, since the v1 list deliberately drops work and mail.
    /// A session link or a worker receipt alone is never evidence of a live assignment.
    fn item_data(&self, item: &ItemRecord, authorized: bool) -> Value {
        let state = self.host.state();
        let worker = authorized
            .then(|| {
                let (tab, generation) = {
                    let store = self.items();
                    let current = store
                        .get(&item.id)
                        .filter(|row| row.bot == item.bot && row.version == item.version)?;
                    let work = current.work.as_ref()?;
                    (work_tab(&state, work)?, work.generation)
                };
                self.holds_item(tab, &item.id, generation)
                    .then_some(&tab.tab_id)
            })
            .flatten();
        json!({
            "id":item.id, "number":item.number, "status":item.bot_status(), "version":item.version,
            "worker": worker
        })
    }

    fn emit_item(&self, caller: &ControlTab, item: &ItemRecord) {
        if ptc::active() {
            let data = self.item_data(item, self.item_assigner(caller, &item.bot));
            ptc::emit(data, OpStatus::Succeeded);
        }
    }
}

/// Only the bot tool accepts these two extra names. Peer requests keep their existing status enum.
fn parse_bot_status(value: &str) -> R<(&str, Option<ItemStage>)> {
    match value {
        "review" => Ok(("working", Some(ItemStage::Review))),
        "merge" => Ok(("working", Some(ItemStage::Merge))),
        status if STATUSES.contains(&status) => Ok((status, None)),
        _ => fail(format!(
            "status is one of {}, review, merge.",
            STATUSES.join(", ")
        )),
    }
}

/// Match the same check across rounds. Keep targets, ticket numbers and word order
/// intact. A shared kind tag or a new deployment alone isn't a repeated check.
fn check_key(title: &str) -> Option<Vec<&str>> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut words = Vec::new();
    let mut check = false;
    for word in title.split_whitespace() {
        let token = word.trim_matches(['(', ')', ',', ':']);
        if token
            .strip_prefix(['v', 'V'])
            .is_some_and(|v| v.split('.').all(digits))
            || token.strip_suffix("회차").is_some_and(digits)
            || token.strip_suffix('차').is_some_and(digits)
            || (matches!(words.last().copied(), Some("round" | "Round")) && digits(token))
        {
            continue;
        }
        check |= matches!(
            token,
            "확인" | "점검" | "검증" | "재확인" | "check" | "Check" | "verify" | "Verify"
        );
        words.push(word);
    }
    (check && words.len() >= 2).then_some(words)
}

fn related_check(store: &Items, item: &ItemRecord) -> Option<u32> {
    if !matches!(item.bot_status(), "planned" | "working" | "waiting") {
        return None;
    }
    let key = check_key(&item.title)?;
    store.bot_open(&item.bot).find_map(|other| {
        (other.status != "needs_you"
            && other
                .wait
                .as_ref()
                .is_none_or(|w| w.text.trim() != PAUSED_WORKER)
            && check_key(&other.title).as_ref() == Some(&key))
        .then_some(other.number)
    })
}

/// One line of an item in a list.
fn item_line(item: &ItemRecord) -> String {
    let mut line = format!("- #{} [{}] {}", item.number, item.bot_status(), item.title);
    if let Some(question) = &item.question {
        if question.decisions.is_empty() {
            line.push_str(&format!(" — asks: {}", question.text));
            if !question.options.is_empty() {
                line.push_str(&format!(" ({})", question.options.join(" / ")));
            }
        } else {
            let asked: Vec<String> = question
                .decisions
                .iter()
                .map(|decision| match decision.options.is_empty() {
                    true => decision.question.clone(),
                    false => format!("{} ({})", decision.question, decision.options.join(" / ")),
                })
                .collect();
            line.push_str(&format!(" — asks: {}", asked.join("; ")));
        }
        line.push_str(&format!(" [question {}]", question.id));
    }
    if let Some(wait) = &item.wait {
        line.push_str(&format!(" — waits on {}", wait.text));
        if let Some(until) = &wait.until {
            line.push_str(&format!(" until {until}"));
        }
    }
    if let Some(until) = &item.snoozed_until {
        line.push_str(&format!(" (snoozed until {until})"));
    }
    if let Some(first) = &item.after {
        line.push_str(&format!(" (after {first})"));
    }
    if item.stale == Some(true) {
        line.push_str(" (stale)");
    }
    if let Some(until) = &item.limit_until {
        line.push_str(&format!(
            " (its sessions wait for a usage limit until {until})"
        ));
    }
    line
}

pub(super) fn item_store_error(error: std::io::Error) -> Fail {
    Fail::other(format!("Could not access bot items: {error}"))
}

/// The predecessor `key` names for item `of` of `bot` (Orca's task `deps`, one per item, the same bot's): its id, or
/// None for "" (no predecessor). Refused when it names no item of the bot, the item itself, or one that waits on it.
pub fn predecessor(
    store: &crate::agentctl::journal::items::Items,
    bot: &str,
    of: Option<&str>,
    key: &str,
) -> R<Option<String>> {
    let key = key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    let Some(first) = store.find(bot, key).map_err(item_store_error)? else {
        return fail(format!("after names no item \"{key}\" of this bot."));
    };
    let mut seen = HashSet::new();
    let mut at = Some(first.id.clone());
    while let Some(id) = at {
        if Some(id.as_str()) == of {
            return fail(
                "after would make the items wait on each other; pick an item that does not wait on this one.",
            );
        }
        if !seen.insert(id.clone()) {
            break;
        }
        at = store.get(&id).and_then(|item| item.after.clone());
    }
    Ok(Some(first.id.clone()))
}

/// Why `item`'s worker may not start yet: its predecessor is not done (Orca's `pending` until every dep is
/// `completed`). None when it may.
pub fn waits_for(
    store: &crate::agentctl::journal::items::Items,
    item: &ItemRecord,
) -> Option<String> {
    let id = item.after.as_deref()?;
    match store.get(id) {
        Some(first) if first.status == "done" => None,
        Some(first) => Some(format!(
            "Item #{} waits for #{} “{}” to be done first (it is {}). Its worker starts once that item is done; to start it anyway, clear its after link (momo_item set after \"\").",
            item.number, first.number, first.title, first.status
        )),
        None => Some(format!(
            "Item #{} waits for an item that is gone. Clear its after link (momo_item set after \"\") to start it.",
            item.number
        )),
    }
}

fn closing_line(item: &ItemRecord, at: &str) -> String {
    format!(
        "- {} | item #{} | {} | {}\n",
        &at[..at.len().min(10)],
        item.number,
        item.status,
        item.title.replace('\n', " ")
    )
}

impl AgentControl {
    /// Called with a bot lifecycle read guard after releasing the item store. Worker
    /// retirement can outlive a rename or deletion. Resolve the id again, never its name.
    pub(super) fn journal_line(&self, id: &str, line: &str, at: &str) {
        use super::bot_files;
        let Ok(bot) = self.bot_by_id(id) else {
            return;
        };
        let folder = Path::new(&bot.folder);
        if bot.moving.is_some()
            || bot.folder_identity.as_ref().is_some_and(|identity| {
                crate::fs::disk::directory_identity(folder).as_ref().ok() != Some(identity)
            })
        {
            eprintln!("[items] journal line not written for unavailable bot folder {id}");
            return;
        }
        let month = &at[..at.len().min(7)];
        let rel = format!("memory/journal/{month}.md");
        let written = bot_files::prepare_file(folder, &rel)
            .and_then(|_| bot_files::inside(folder, &rel))
            .and_then(|path| {
                bot_files::no_follow(std::fs::OpenOptions::new().create(true).append(true))
                    .open(path)
                    .and_then(|mut file| file.write_all(line.as_bytes()))
                    .map_err(|error| Fail::Tool(error.to_string()))
            });
        if let Err(error) = written {
            eprintln!(
                "[items] journal line not written for {id}: {}",
                error.message()
            );
        }
    }
}

/// When this item becomes stale, including the clock restart when it wakes from a snooze.
fn stale_at(item: &ItemRecord, days: f64, working: bool) -> Option<f64> {
    if !item.is_open()
        || days <= 0.0
        || (working && matches!(item.status.as_str(), "working" | "waiting"))
    {
        return None;
    }
    let start = item.touched.max(
        item.snoozed_until
            .as_deref()
            .and_then(parse_iso)
            .unwrap_or(0.0),
    );
    let factor = if item.status == "planned" {
        PLANNED_STALE_FACTOR
    } else {
        1.0
    };
    Some(start + days * factor * DAY_MS)
}

/// The tab holding an item's session link: by its tab id (including pre-relaunch `former_ids`), or by its session file
/// on this computer.
fn matches_link(tab: &ControlTab, target: &str) -> bool {
    tab.tab_id == target
        || tab.former_ids.iter().any(|id| id == target)
        || (tab.device.is_none() && tab.session_path.as_deref() == Some(target))
}

pub(super) fn link_tab<'a>(state: &'a HostState, target: &str) -> Option<&'a ControlTab> {
    state.tabs.iter().find(|tab| matches_link(tab, target))
}

impl AgentControl {
    pub(in crate::agentctl::service) fn worker_blocks_work(&self, tab: &ControlTab) -> bool {
        if self.skills.relock().review_pin(&tab.tab_id).is_some() {
            return true;
        }
        let store = self.items();
        store.all_open().any(|row| {
            row.work.as_ref().is_some_and(|work| {
                work.authorized()
                    && matches_work(tab, work)
                    && (work.review || store.blocks_work(&row.bot, &row.id))
            })
        })
    }

    pub(super) fn worker_item_finished(&self, tab: &ControlTab) -> Option<bool> {
        self.worker_item_released(tab, |_| false)
    }

    pub(super) fn worker_item_released(
        &self,
        tab: &ControlTab,
        release_working: impl Fn(&ItemWork) -> bool,
    ) -> Option<bool> {
        self.items().worker_item_finished(
            tab.device.as_deref(),
            &tab.tab_id,
            &tab.former_ids,
            tab.session_path.as_deref(),
            |saved| same_worker_session(tab, saved),
            release_working,
        )
    }
}

/// What a review was opened to judge. A board link can appear after the
/// verdict, and stays there when a different generation takes over.
#[derive(Clone)]
pub(in crate::agentctl::service) struct ReviewTarget {
    pub item: String,
    generation: u64,
    session: String,
    device: Option<String>,
}

impl ReviewTarget {
    pub fn new(item: &str, work: &ItemWork, session: &str) -> Self {
        Self {
            item: item.into(),
            generation: work.generation,
            session: session.into(),
            device: work.device.clone(),
        }
    }

    pub fn current<'a>(&self, item: &'a ItemRecord) -> Option<&'a ItemWork> {
        item.work.as_ref().filter(|work| {
            item.id == self.item
                && item.is_open()
                && work.authorized()
                && work.generation == self.generation
                && work.device == self.device
                && work.session.as_ref() == Some(&self.session)
        })
    }

    pub(super) fn promote(&mut self, old: &str, new: &str) {
        if self.device.is_none() && self.session == old {
            self.session = new.into();
        }
    }
}

/// The tab matching `work`'s device, `accepted_tab`/`former_ids`, or `work.session`, regardless of `released`.
fn matches_work(tab: &ControlTab, work: &ItemWork) -> bool {
    !tab.viewing && identifies_worker(tab, work)
}

fn identifies_worker(tab: &ControlTab, work: &ItemWork) -> bool {
    tab.device == work.device
        && (work
            .accepted_tab
            .as_ref()
            .is_some_and(|id| id == &tab.tab_id || tab.former_ids.contains(id))
            || work
                .session
                .as_ref()
                .is_some_and(|path| same_worker_session(tab, path)))
}

// A revoked bound worker may already have received its first prompt.
// Only failed setups and unbound reservations need a host abort.
fn paired_rollback_device(work: &ItemWork) -> Option<&str> {
    work.device
        .as_deref()
        .filter(|_| work.session.is_none() || work.rollback_pending)
}

fn worker_still_present(
    state: &HostState,
    work: &ItemWork,
    idle_ok: bool,
    closing: Option<&str>,
) -> bool {
    let device = work.device.as_deref();
    let inactive = |status| status == TabStatus::Exited || idle_ok && status == TabStatus::Ready;
    // A view cannot grant access to a worker, but a live view is a reason
    // to keep the assignment while the owning host catches up.
    let paired_open = |tab: &str| {
        device.is_some()
            && work.session.is_none()
            && tab.strip_prefix("item-") == Some(work.effect_key.as_str())
    };
    let tab_present = state.tabs.iter().any(|tab| {
        let tagged = device.is_none()
            && tab.device.is_none()
            && work.process_tag.is_some()
            && work.process_tag == tab.process_tag;
        let opening = tab.device == work.device && paired_open(&tab.tab_id);
        if Some(tab.tab_id.as_str()) == closing
            || !(tagged || opening || identifies_worker(tab, work))
        {
            return false;
        }
        !inactive(tab.status)
            || tab.reconnecting
            || tab.busy
            || tab.recovering()
            || tab.session_held
            || tab.session_moved
            || tab.setup_pending
            || !tab.asks.is_empty()
            || tab.status == TabStatus::Exited
                && tab
                    .lane_tab
                    .as_deref()
                    .is_some_and(crate::sidecar::has_live_lane)
    });
    tab_present
        || state.summaries(device).iter().any(|row| {
            let unsaved = row.session_path.strip_prefix("tab:");
            let same_tab = paired_open(&row.tab_id)
                || unsaved.is_some_and(paired_open)
                || work
                    .accepted_tab
                    .as_deref()
                    .is_some_and(|id| row.tab_id == id || unsaved == Some(id));
            let same_session = work.session.as_deref().is_some_and(|path| {
                row.session_path == path
                    || row.session_id.as_deref() == Some(path)
                    || device.is_none()
                        && crate::agentctl::journal::items::same_local_worker(
                            &row.session_path,
                            path,
                        )
                    || crate::agentctl::journal::items::lists_conversation(&row.session_path, path)
                    || crate::agentctl::journal::items::lists_conversation(path, &row.session_path)
            });
            (same_tab || same_session)
                && (!inactive(row.status)
                    || row.ask.is_some()
                    || row.settling
                    || super::super::types::running_agent_count(Some(row)) > 0)
        })
}

fn worker_tab<'a>(state: &'a HostState, work: &ItemWork) -> Option<&'a ControlTab> {
    state.tabs.iter().find(|tab| matches_work(tab, work))
}

/// The tab currently executing `item`'s managed `work` assignment (matching `device`, `accepted_tab`/`former_ids`, or
/// promoted `work.session`), if any.
pub(super) fn work_tab<'a>(state: &'a HostState, work: &ItemWork) -> Option<&'a ControlTab> {
    (!work.released).then(|| worker_tab(state, work)).flatten()
}

/// The open tab a session link of `item` names. The item's own worker is looked up on its computer, also after the
/// assignment was released.
pub(super) fn linked_tab<'a>(
    state: &'a HostState,
    item: &ItemRecord,
    target: &str,
) -> Option<&'a ControlTab> {
    match &item.work {
        Some(work) if managed_target(work, target) => worker_tab(state, work),
        _ => link_tab(state, target),
    }
}

/// The session file or native id a tab's links may name: none while it has no session or only a placeholder.
fn settled_path(tab: &ControlTab) -> Option<&str> {
    tab.session_path
        .as_deref()
        .filter(|path| !path.is_empty() && !crate::agent::journal::is_pending_native_id(path))
}

fn session_tab<'a>(state: &'a HostState, name: &str) -> Option<&'a ControlTab> {
    state
        .tabs
        .iter()
        .find(|tab| tab.tab_id == name)
        .or_else(|| {
            state
                .tabs
                .iter()
                .find(|tab| tab.task.as_deref() == Some(name) || matches_link(tab, name))
        })
        .or_else(|| {
            let mut remote = state
                .tabs
                .iter()
                .filter(|tab| tab.device.is_some() && tab.session_path.as_deref() == Some(name));
            let tab = remote.next()?;
            remote.next().is_none().then_some(tab)
        })
}

/// Check every known name while holding the same journal lock as the write.
fn check_session_link(store: &Items, id: &str, name: &str, tab: Option<&ControlTab>) -> R<()> {
    let device = tab.and_then(|tab| tab.device.as_deref());
    let check = |name: &str| store.check_session(id, device, name).map_err(Fail::Tool);
    check(name)?;
    if let Some(tab) = tab {
        check(&tab.tab_id)?;
        for alias in tab.former_ids.iter().chain(&tab.session_path) {
            check(alias)?;
        }
    }
    Ok(())
}

fn managed_target(work: &ItemWork, target: &str) -> bool {
    work.session.as_deref() == Some(target)
        || work.accepted_tab.as_deref() == Some(target)
        || crate::agent::journal::is_pending_native_id(target)
}

/// A managed session path belongs to its assigned computer, even when a
/// different local session happens to have the same path.
fn item_link_tab<'a>(
    state: &'a HostState,
    item: &ItemRecord,
    link: &ItemLink,
) -> Option<&'a ControlTab> {
    let target = link.target.as_str();
    if let Some(work) = item.work.as_ref().filter(|work| {
        managed_target(work, target)
            && link
                .device
                .as_ref()
                .is_none_or(|d| work.device.as_ref() == Some(d))
    }) {
        return work_tab(state, work);
    }
    if let Some(device) = link.device.as_ref() {
        return state.tabs.iter().find(|tab| {
            tab.device.as_ref() == Some(device)
                && (matches_link(tab, target) || tab.session_path.as_deref() == Some(target))
        });
    }
    link_tab(state, target)
}

fn record_evidence(
    item: &mut ItemRecord,
    report: &str,
    kind: &str,
    text: &str,
    checks: &[ReportCheck],
    runs: &[Receipt],
) {
    let generation = item.evidence_generation();
    let spec = item.specification();
    let review = kind == "review" || item.work.as_ref().is_some_and(|w| w.review);
    let source = if review {
        EvidenceSource::Review
    } else {
        EvidenceSource::Worker
    };
    let mut rows = Vec::new();
    let mut add = |command: String, passed: Option<bool>, run: Option<&Receipt>| {
        let status = match passed {
            _ if run.is_some_and(|r| r.stale || r.passed != passed) => EvidenceStatus::Stale,
            Some(true) if run.is_none_or(|r| r.fingerprint.is_some()) => EvidenceStatus::Passed,
            Some(false) => EvidenceStatus::Failed,
            _ => EvidenceStatus::Unknown,
        };
        rows.push(ItemEvidence {
            report: report.to_owned(),
            source: if run.is_some() {
                EvidenceSource::Check
            } else {
                source
            },
            command,
            status,
            generation,
            passed,
            fingerprint: run.map_or_else(|| Some(spec.clone()), |r| r.fingerprint.clone()),
            done_means: item.done_means.clone(),
            run: run.map(|r| r.id.clone()),
        });
    };
    let mut recorded: HashSet<_> = item
        .evidence
        .iter()
        .filter_map(|row| row.run.as_ref())
        .collect();
    // An automatic report includes every attempt in order. Match backwards
    // so a summary that cites only the last rerun still gets the newest one.
    let mut attempts: HashMap<&str, Vec<&Receipt>> = HashMap::new();
    for run in runs {
        attempts.entry(&run.command).or_default().push(run);
    }
    let matched: Vec<_> = checks
        .iter()
        .rev()
        .map(|check| {
            let receipt = check_invocation(&check.command)
                .and_then(|command| attempts.get_mut(command.as_ref()))
                .and_then(Vec::pop);
            (check, receipt)
        })
        .collect();
    for (check, receipt) in matched.into_iter().rev() {
        if let Some(r) = receipt {
            recorded.insert(&r.id);
        }
        add(check.command.clone(), Some(check.passed), receipt);
    }
    if review {
        add(
            cut(text.lines().next().unwrap_or_default(), 240),
            super::super::messages::review_decision(text),
            None,
        );
    }
    for run in runs {
        if recorded.insert(&run.id) {
            add(run.command.clone(), run.passed, Some(run));
        }
    }
    item.evidence.extend(rows);
}

#[test]
fn report_rows_keep_original_results_but_never_pass_after_input_or_generation_changes() {
    let mut item = ItemRecord {
        done_means: Some("Tests and lint".into()),
        ..Default::default()
    };
    let checks = [
        ReportCheck {
            command: "test".into(),
            passed: true,
        },
        ReportCheck {
            command: "lint".into(),
            passed: false,
        },
    ];
    record_evidence(&mut item, "r", "done", "ok", &checks, &[]);
    record_evidence(&mut item, "v", "review", "APPROVE", &[], &[]);
    record_evidence(&mut item, "v2", "review", "pending", &[], &[]);
    let data = json!(item);
    assert_eq!(data["evidence"][0]["status"], "passed");
    assert_eq!(data["evidence"][0]["doneMeans"], "Tests and lint");
    assert_eq!(data["evidence"][1]["status"], "failed");
    assert_eq!(data["evidence"][2]["source"], "review");
    assert_eq!(data["evidence"][3]["status"], "unknown");
    let mut restored: ItemRecord = serde_json::from_value(data).unwrap();
    restored.work = Some(
        serde_json::from_value(json!({"generation":1,"requestedBy":"bot","effectKey":"one"}))
            .unwrap(),
    );
    restored.expire_evidence();
    assert!(
        restored
            .evidence
            .iter()
            .all(|e| e.status == EvidenceStatus::Stale)
    );
    item.evidence[0].fingerprint = Some("old".into());
    item.expire_evidence();
    assert_eq!(item.evidence[0].status, EvidenceStatus::Stale);
    assert_eq!(item.evidence[0].passed, Some(true));
    item.done_means = None;
    item.expire_evidence();
    assert!(
        item.evidence
            .iter()
            .all(|e| e.status == EvidenceStatus::Stale)
    );
}

fn record_worker_event(
    item: &mut ItemRecord,
    link: &str,
    kind: &str,
    text: &str,
    report: &str,
    checks: Option<bool>,
    now: f64,
) {
    let at = iso(now.max(0.0) as u64);
    let subject = cut(
        text.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or(""),
        240,
    );
    let event = item.event(
        &at,
        "bot",
        "worker",
        Some(subject.as_str()).filter(|subject| !subject.is_empty()),
    );
    event.link = Some(link.to_owned());
    event.state = Some(kind.to_owned());
    event.report = Some(report.to_owned());
    event.note = checks.map(|passed| {
        if passed {
            episode::PASSED
        } else {
            episode::FAILED
        }
        .into()
    });
    item.version += 1;
    item.updated_at = at;
    item.touched = now;
}

pub(super) const PAUSED_WORKER: &str = "일시정지";
pub(super) const WORKER_CLOSED: &str =
    "The worker closed without a result. Check the saved work before reassigning this item.";

impl ItemRecord {
    fn awaiting_replacement(&self, tab: &str) -> bool {
        self.status == "waiting"
            && self
                .wait
                .as_ref()
                .is_some_and(|wait| wait.text == WORKER_CLOSED)
            && self
                .events
                .iter()
                .rev()
                .find(|e| e.kind == "status")
                .is_some_and(|e| e.actor == "bot" && e.text.as_deref() == Some("waiting"))
            && self.work.as_ref().is_some_and(|work| {
                work.authorized()
                    && work.generation > 1
                    && work.accepted_tab.as_deref() == Some(tab)
            })
    }

    fn can_recover(&self, now: f64) -> bool {
        self.bot_status() == "working" && self.question.is_none() && !self.snoozed(now)
    }

    pub(super) fn recovery_enabled(&self, bots: &Bots, now: f64) -> bool {
        self.can_recover(now)
            && bots
                .all()
                .iter()
                .any(|bot| bot.id == self.bot && !bot.paused && bot.moving.is_none())
    }

    // The bot still owns closure. A result goes to review, a terminal
    // failure waits with the assignment intact for the bot's next decision.
    fn settle_worker(&mut self, now: f64, failure: Option<&str>) {
        let at = self.updated_at.clone();
        if let Some(reason) = failure {
            self.status = "waiting".into();
            self.wait = Some(ItemWait {
                text: reason.into(),
                until: None,
                at: Some(at.clone()),
            });
        } else {
            self.stage = Some(ItemStage::Review);
        }
        settle_status(self, "working", &at, now, "bot", failure, false);
    }

    pub(in crate::agentctl::service) fn reconcile_worker(
        &mut self,
        now: f64,
        failure: Option<&str>,
    ) {
        self.version += 1;
        self.updated_at = iso(now.max(0.0) as u64);
        self.touched = now;
        self.settle_worker(now, failure);
    }
}

fn blocked_worker_mail(
    item: &mut ItemRecord,
    session: &str,
    report: &str,
    text: &str,
    wait_reason: &str,
    now: f64,
) -> Mail {
    let mut mail = Mail::new(report, "momo", "Momo", "", MailKind::Blocked, text, now);
    mail.group_origin = item.group_origin().cloned();
    mail.instruction = Some(
        "Check the worker and its saved work before retrying or reassigning this item.".into(),
    );
    record_worker_event(item, session, "blocked", text, report, None, now);
    item.settle_worker(now, Some(wait_reason));
    mail
}

fn accepts_report(store: &Items, item: &ItemRecord, caller: &ControlTab) -> bool {
    if !item.links.iter().any(|link| {
        link.kind == "session"
            && (link.target == caller.tab_id || caller.session_path.as_ref() == Some(&link.target))
            && item
                .link_device(link)
                .is_none_or(|device| caller.device.as_deref() == Some(device))
    }) {
        return false;
    }
    if !std::iter::once(&caller.tab_id)
        .chain(&caller.session_path)
        .all(|name| {
            store
                .session_owner(caller.device.as_deref(), name)
                .is_none_or(|owner| owner.id == item.id)
        })
    {
        return false;
    }
    item.work
        .as_ref()
        .is_none_or(|work| work.authorized() && matches_work(caller, work))
}

/// Keep the raw journal for checkout guards and history. Old links on a
/// different item must never mirror the current holder's progress.
pub(super) fn board_item<'a>(
    store: &Items,
    item: &'a ItemRecord,
) -> std::borrow::Cow<'a, ItemRecord> {
    let mut view = std::borrow::Cow::Borrowed(item);
    if let Some(work) = &item.work
        && [&work.session, &work.accepted_tab]
            .into_iter()
            .flatten()
            .any(|name| {
                store
                    .session_owner(work.device.as_deref(), name)
                    .is_some_and(|owner| owner.id != item.id)
            })
    {
        view.to_mut().work = None;
    }
    for (index, link) in item.links.iter().enumerate().rev() {
        if link.kind != "session" {
            continue;
        }
        let device = item.link_device(link);
        if store.session_shared(device, &link.target) {
            if store
                .session_owner(device, &link.target)
                .is_some_and(|owner| owner.id != item.id)
            {
                view.to_mut().links.remove(index);
            } else if link.meter.is_none() {
                // No boundary was recorded for a legacy shared session.
                // Never charge its lifetime high-water mark to one of its items.
                let link = &mut view.to_mut().links[index];
                link.total_tokens = None;
                link.meter = Some(ItemMeter {
                    start: 0,
                    baseline: None,
                });
            }
        }
    }
    view
}

/// An active review or a historical link cannot establish assignment.
pub(super) fn board_session(item: &ItemRecord) -> Option<&str> {
    let work = item
        .work
        .as_ref()
        .filter(|work| item.is_open() && work.authorized())?;
    work.session
        .as_deref()
        .filter(|name| !crate::agent::journal::is_pending_native_id(name))
        .or(work.accepted_tab.as_deref())
}

/// A cross review (#762) follows the current holder and has no branch of its own.
/// Keep its link while running or waiting, including when only the tab knows it.
/// A previous generation may still have a live tab while it shuts down.
pub(super) fn active_reviews<'a>(
    state: &HostState,
    item: &'a ItemRecord,
    bot: Option<&BotRecord>,
    store: &Items,
) -> Vec<(&'a ItemLink, &'static str)> {
    let Some(work) = item.work.as_ref().filter(|_| board_session(item).is_some()) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut reviews = Vec::new();
    let start = item
        .links
        .iter()
        .position(|link| {
            link.kind == "session"
                && item.link_device(link) == work.device.as_deref()
                && work.names(&link.target)
        })
        .map_or(0, |index| index + 1);
    for link in &item.links[start..] {
        if link.kind != "session" || work.names(&link.target) {
            continue;
        }
        let Some(tab) = item_link_tab(state, item, link) else {
            continue;
        };
        let status = session_state(tab);
        if !matches!(status, "working" | "waiting")
            || matches_work(tab, work)
            || tab.worktree.is_some()
            || tab.viewing
            || tab.session_moved
            || !seen.insert(&tab.tab_id)
            || check_session_link(store, &item.id, &link.target, Some(tab)).is_err()
            || store.revoked_worker(
                tab.device.as_deref(),
                &tab.tab_id,
                tab.session_path.as_deref(),
            )
            || bot.is_some_and(|bot| {
                bot.workers.iter().any(|worker| {
                    worker.branch.is_some()
                        && super::bots::worker_tab(worker, std::slice::from_ref(tab)).is_some()
                })
            })
        {
            continue;
        }
        reviews.push((link, status));
    }
    reviews
}

/// Build the read-only links for both generations of the board. Keep files,
/// URLs and PRs in order. A binding may have promoted before its link.
pub(super) fn board_links(
    state: &HostState,
    item: &ItemRecord,
    reviews: Vec<(&ItemLink, &'static str)>,
) -> Vec<ItemLink> {
    let target = board_session(item);
    let mut emitted = false;
    let mut links = Vec::new();
    for link in &item.links {
        if link.kind != "session" {
            links.push(link.clone());
        } else if !emitted
            && target == Some(link.target.as_str())
            && item.link_device(link) == item.work.as_ref().and_then(|work| work.device.as_deref())
        {
            emitted = true;
            links.push(ItemLink {
                meter: None,
                device: None,
                state: Some(link_state(state, item, link).into()),
                ..link.clone()
            });
        }
    }
    if let Some(target) = target.filter(|_| !emitted) {
        let mut link = ItemLink {
            kind: "session".into(),
            target: target.into(),
            ..Default::default()
        };
        link.state = Some(link_state(state, item, &link).into());
        links.push(link);
    }
    links.extend(reviews.into_iter().map(|(link, status)| ItemLink {
        meter: None,
        device: None,
        state: Some(status.into()),
        ..link.clone()
    }));
    links
}

fn link_state(state: &HostState, item: &ItemRecord, link: &ItemLink) -> &'static str {
    match item_link_tab(state, item, link) {
        Some(tab) => session_state(tab),
        None if state
            .deleted_at_path(&link.target, item.link_device(link))
            .is_some() =>
        {
            "gone"
        }
        None => "done",
    }
}

/// The same worker can be linked by its saved session, current tab and former tab ids.
pub(super) fn item_sessions<'a>(
    state: &'a HostState,
    item: &ItemRecord,
) -> Vec<(&'a ControlTab, u64)> {
    let mut sessions = Vec::new();
    let mut seen = HashMap::<&str, usize>::new();
    for link in item
        .links
        .iter()
        .rev()
        .filter(|link| link.kind == "session")
    {
        let Some(tab) = item_link_tab(state, item, link) else {
            continue;
        };
        let index = *seen.entry(&tab.tab_id).or_insert_with(|| {
            sessions.push((tab, 0u64));
            sessions.len() - 1
        });
        sessions[index].1 = sessions[index].1.max(link.total_tokens.unwrap_or_default());
    }
    if let Some(tab) = item.work.as_ref().and_then(|work| work_tab(state, work))
        && !seen.contains_key(tab.tab_id.as_str())
    {
        sessions.push((tab, 0));
    }
    sessions
}

impl ItemMeter {
    pub(super) fn delta(&self, total: u64) -> u64 {
        self.baseline.map_or(0, |base| total.saturating_sub(base))
    }
}

fn session_link_matches(tab: &ControlTab, link: &ItemLink, work: Option<&ItemWork>) -> bool {
    link.kind == "session"
        && (work.is_some_and(|work| managed_target(work, &link.target))
            || (link.device == tab.device
                && (matches_link(tab, &link.target)
                    || tab.session_path.as_ref() == Some(&link.target))))
}

pub(super) fn session_meter(item: &ItemRecord, tab: &ControlTab) -> ItemMeter {
    let managed = item
        .work
        .as_ref()
        .filter(|work| !work.released && matches_work(tab, work));
    item.links
        .iter()
        .filter(|link| session_link_matches(tab, link, managed))
        .find_map(|link| link.meter)
        .unwrap_or_else(|| {
            // A legacy dedicated worker started fresh. Never let its visible
            // clock predate the item's creation or earliest known binding.
            let start = item
                .events
                .iter()
                .find(|event| {
                    event.kind == "linked"
                        && event
                            .text
                            .as_deref()
                            .is_some_and(|name| matches_link(tab, name))
                })
                .and_then(|event| parse_iso(&event.at))
                .or_else(|| parse_iso(&item.created_at))
                .unwrap_or_default();
            ItemMeter {
                start: start as u64,
                baseline: Some(0),
            }
        })
}

impl AgentControl {
    /// A linked offline session, or an old shared one, has no safe initial
    /// counter. Start at its first committed sample, once, on the owning host.
    pub(super) fn start_item_meter(
        &self,
        id: &str,
        tab: &ControlTab,
        meter: ItemMeter,
        baseline: u64,
    ) {
        let mut store = self.items();
        let Some(item) = store.get(id).filter(|item| item.is_open()) else {
            return;
        };
        let projected = board_item(&store, item);
        if session_meter(&projected, tab) != meter {
            return;
        }
        let start = if meter.start == 0 {
            self.now() as u64
        } else {
            meter.start
        };
        if let Err(error) = store.change(id, |item| {
            let work = item.work.as_ref().filter(|work| matches_work(tab, work));
            for link in &mut item.links {
                if session_link_matches(tab, link, work) {
                    link.meter = Some(ItemMeter {
                        start,
                        baseline: Some(baseline),
                    });
                    link.total_tokens = None;
                }
            }
        }) {
            eprintln!("[items] could not save initial usage for {id}: {error}");
        }
    }
}

/// Save only one high-water mark per worker, even across repeated reports and a promoted session id.
fn keep_tokens(item: &mut ItemRecord, tab: &ControlTab, tokens: u64) {
    if tokens == 0 {
        return;
    }
    let mut saved = session_meter(item, tab).delta(tokens);
    let mut selected = None;
    let managed = item
        .work
        .as_ref()
        .filter(|work| !work.released && matches_work(tab, work));
    for (index, link) in item.links.iter_mut().enumerate() {
        if session_link_matches(tab, link, managed) {
            if let Some(meter) = link.meter.as_mut() {
                meter.baseline.get_or_insert(tokens);
            }
            if selected.is_none() || tab.session_path.as_ref() == Some(&link.target) {
                selected = Some(index);
            }
            saved = saved.max(link.total_tokens.take().unwrap_or_default());
        }
    }
    if let Some(index) = selected
        && saved > 0
    {
        item.links[index].total_tokens = Some(saved);
    }
}

/// Read-time facts without copying an item's history. Only detail and v1 read each link's state.
pub(super) fn read_facts(
    state: &HostState,
    item: &ItemRecord,
    bot: Option<&BotRecord>,
    mut session: impl FnMut(usize, &str),
) -> (Option<f64>, Option<String>, Option<&'static str>) {
    let mut working = false;
    let mut startup = None;
    let mut all_limited = true;
    let mut earliest = f64::INFINITY;
    for (index, link) in item
        .links
        .iter()
        .enumerate()
        .filter(|(_, link)| link.kind == "session")
    {
        let status = match item_link_tab(state, item, link) {
            Some(tab) => {
                startup = tab.worker_startup().or(startup);
                if let Some(retry) = tab.scheduled_retry.as_ref().filter(|retry| retry.limit) {
                    earliest = earliest.min(retry.at);
                } else {
                    all_limited = false;
                }
                session_state(tab)
            }
            None if state
                .deleted_at_path(&link.target, item.link_device(link))
                .is_some() =>
            {
                "gone"
            }
            None => "done",
        };
        working |= matches!(status, "working" | "waiting");
        session(index, status);
    }
    if !working && let Some(tab) = item.work.as_ref().and_then(|work| work_tab(state, work)) {
        startup = tab.worker_startup();
        if let Some(retry) = tab.scheduled_retry.as_ref().filter(|retry| retry.limit) {
            earliest = earliest.min(retry.at);
        } else {
            all_limited = false;
        }
        working |= matches!(session_state(tab), "working" | "waiting");
    }
    let stale = bot.and_then(|bot| stale_at(item, bot.stale_days?, working));
    let limit = (all_limited && earliest.is_finite()).then(|| iso(earliest.max(0.0) as u64));
    (stale, limit, startup)
}

/// Compute the signal on the board's clock. A journal replay must not age
/// the previous snapshot, or the deadline crossing disappears from the delta.
pub(super) fn needs_check(state: &HostState, item: &ItemRecord, bot: &BotRecord, now: f64) -> bool {
    match item.status.as_str() {
        "waiting" => {
            // An explicit deadline takes precedence over the bot's inactivity threshold.
            let due = item
                .wait
                .as_ref()
                .and_then(|wait| wait.until.as_deref())
                .and_then(parse_iso)
                .or_else(|| stale_at(item, bot.stale_days?, false));
            if due.is_none_or(|at| at > now) {
                return false;
            }
        }
        "working" => {}
        _ => return false,
    }
    can_check_worker(state, item) && !has_active_session(state, item)
}

// Reservations, termination and an unreachable worker host are not evidence of abandonment.
fn can_check_worker(state: &HostState, item: &ItemRecord) -> bool {
    !item.work.as_ref().is_some_and(|work| {
        !work.released
            && (work.revoked
                || work.session.is_none()
                || work.device.as_deref().is_some_and(|id| {
                    state
                        .device(id)
                        .is_none_or(|device| device.state != DeviceState::Online)
                }))
    })
}

pub(super) fn running_worker(state: &HostState, tab: &ControlTab) -> bool {
    super::bots::worker_state(Some(tab)) == ("working", None)
        && tab.status.is_up()
        && !unconfirmed_tab(state, tab)
}

fn unconfirmed_tab(state: &HostState, tab: &ControlTab) -> bool {
    tab.reconnecting
        || tab.session_held
        || tab.session_moved
        || tab.viewing
        || tab.device.as_deref().is_some_and(|id| {
            state
                .device(id)
                .is_none_or(|d| d.state != DeviceState::Online)
        })
}

/// Count the current assignment and its live reviews, or distinct linked
/// sessions on older cards. An unconfirmed zero must never signal a stop.
pub(super) fn active_workers(
    state: &HostState,
    item: &ItemRecord,
    reviews: &[(&ItemLink, &str)],
    pending: Option<&str>,
) -> Option<usize> {
    if item.bot_status() != "working" || !can_check_worker(state, item) {
        return None;
    }
    let mut count = 0;
    let mut unknown = pending.is_some();
    let mut observe = |tab: &ControlTab| {
        if running_worker(state, tab) {
            count += 1;
        } else if unconfirmed_tab(state, tab)
            || tab.recovering()
            || tab.worker_startup().is_some()
            || !tab.asks.is_empty()
            || (tab.device.is_some()
                && tab.status != TabStatus::Ready
                && tab.host_work() != Some(StoredWork::Idle))
        {
            unknown = true;
        }
    };
    if let Some(work) = &item.work {
        if let Some(tab) = work_tab(state, work) {
            observe(tab);
        } else if !work.released && work.device.is_some() {
            return None;
        }
        for (link, _) in reviews {
            if let Some(tab) = item_link_tab(state, item, link) {
                observe(tab);
            }
        }
    } else {
        let sessions = item_sessions(state, item);
        if item.links.iter().any(|link| {
            link.kind == "session"
                && item.link_device(link).is_some()
                && item_link_tab(state, item, link).is_none()
        }) {
            return None;
        }
        for (tab, _) in sessions {
            observe(tab);
        }
    }
    (count > 0 || !unknown).then_some(count)
}

/// Only a running host can confirm that its own worker has no tab. For a paired
/// session the local tab may just be a sleeping view of work on the host.
pub(super) fn worker_presence(state: &HostState, item: &ItemRecord) -> Option<&'static str> {
    if item.bot_status() != "working"
        || !can_check_worker(state, item)
        || has_active_session(state, item)
    {
        return None;
    }
    let sessions = item_sessions(state, item);
    let remote = item
        .work
        .as_ref()
        .is_some_and(|w| !w.released && w.device.is_some())
        || item
            .links
            .iter()
            .any(|l| l.kind == "session" && item.link_device(l).is_some());
    let mut presence = None;
    for (tab, _) in sessions {
        if unconfirmed_tab(state, tab) {
            return None;
        }
        match tab.status {
            TabStatus::Ready => presence = Some("idle"),
            TabStatus::Asleep if tab.device.is_none() => presence = presence.or(Some("notStarted")),
            TabStatus::Asleep if tab.host_work() == Some(StoredWork::Idle) => {
                presence = Some("idle")
            }
            _ => return None,
        }
    }
    presence.or((!remote).then_some("missing"))
}

const FINISH_REMINDER: &str =
    "검토·병합이 끝나면 반드시 `momo_item done`으로 아이템을 닫아 보드를 최신화하세요.";

impl ItemRecord {
    /// A new assignment and a return from an owner or room question already
    /// have a recipient. Give that turn a chance to start. An edit must not
    /// extend the handoff, and a restart must not inherit it.
    pub(in crate::agentctl::service) fn work_handoff(&self, store: &Items) -> Option<f64> {
        self.events
            .iter()
            .rev()
            .take_while(|e| e.id > store.restored_through)
            .find(|e| match e.kind.as_str() {
                "made" | "status" => e.text.as_deref() == Some("working"),
                "linked" => e.text.as_deref().is_some_and(|target| {
                    self.links
                        .iter()
                        .any(|link| link.kind == "session" && link.target == target)
                        || self.work.as_ref().is_some_and(|work| work.names(target))
                }),
                _ => false,
            })
            .and_then(|e| parse_iso(&e.at))
    }

    /// The idle edge precedes the opener's automatic report sweep.
    pub(in crate::agentctl::service) fn collecting_turn(&self, state: &HostState) -> Option<u64> {
        let tab = work_tab(state, self.work.as_ref()?)?;
        if !tab.auto_closable || tab.hidden || state.parent_of(&tab.tab_id).is_none() {
            return None;
        }
        Some(tab.last_run.as_ref()?.id.unwrap_or_default())
    }

    /// Only confirmed activity rearms recovery. Unknown or held work keeps
    /// any receipt, so reconnecting a viewer cannot start a second turn.
    pub(in crate::agentctl::service) fn recovery_activity(
        &self,
        state: &HostState,
        store: &Items,
        now: f64,
    ) -> Option<bool> {
        if !self.can_recover(now) || waits_for(store, self).is_some() {
            return None;
        }
        let item = board_item(store, self);
        let count = active_workers(state, &item, &[], None)?;
        if count > 0 {
            return Some(true);
        }
        // Terminal errors belong to ChildWatch, after its retry grace.
        // A cut-off turn waits for a person, and cannot be resumed by Home.
        if item_sessions(state, &item).iter().any(|(tab, _)| {
            tab.cut_off.is_some()
                || tab.user_touched
                || tab.setup_pending
                || tab.settling
                || matches!(session_state(tab), "failed" | "stopped")
        }) {
            return None;
        }
        worker_presence(state, &item).map(|_| false)
    }

    /// An earlier version could save the report but leave the board working.
    /// Never reuse a report across a subsequent status change or reassignment.
    pub(in crate::agentctl::service) fn uncollected_result(&self) -> bool {
        let Some(work) = self.work.as_ref().filter(|w| w.authorized() && !w.review) else {
            return false;
        };
        self.events
            .iter()
            .rev()
            .take_while(|event| !matches!(event.kind.as_str(), "status" | "edited"))
            .find(|event| {
                event.kind == "worker" && event.link.as_deref().is_some_and(|link| work.names(link))
            })
            .is_some_and(|event| event.state.as_deref() == Some("done"))
    }

    /// Review evidence may contain several checks for one report. Only
    /// distinct reports on this assignment count as rounds.
    pub(in crate::agentctl::service) fn finish_notice(
        &self,
        state: &HostState,
        now: f64,
    ) -> Option<String> {
        const GRACE_MS: f64 = 5.0 * 60_000.0;
        let work = self.work.as_ref().filter(|work| work.authorized())?;
        if self.status != "working"
            || self.question.is_some()
            || self.snoozed(now)
            || work.session.is_none()
            || work.device.as_deref().is_some_and(|id| {
                state
                    .device(id)
                    .is_none_or(|d| d.state != DeviceState::Online)
            })
        {
            return None;
        }
        let reviews = self
            .evidence
            .iter()
            .filter(|e| e.source == EvidenceSource::Review && e.generation == work.generation)
            .map(|e| &e.report)
            .collect::<HashSet<_>>()
            .len();
        if reviews <= 2 {
            let latest = self.events.iter().rev().find(|e| {
                e.kind == "worker" && e.link.as_deref().is_some_and(|link| work.names(link))
            })?;
            if latest.state.as_deref() != Some("done") || now - self.touched < GRACE_MS {
                return None;
            }
        }
        if has_active_session(state, self) {
            return None;
        }
        Some(format!("{}\n{FINISH_REMINDER}", item_line(self)))
    }
}

fn has_active_session(state: &HostState, item: &ItemRecord) -> bool {
    item_sessions(state, item)
        .iter()
        .any(|(tab, _)| tab.recovering() || matches!(session_state(tab), "working" | "waiting"))
}

/// Only fields projected by `bot_context` warrant another pass over the chats.
fn context_changed(old: &ItemRecord, new: &ItemRecord, now: f64) -> bool {
    if old.status == new.status
        && old.stage == new.stage
        && old.title == new.title
        && old.question == new.question
        && old.snoozed_until == new.snoozed_until
        && (old.status != "planned" || old.after == new.after)
        && (old.status != "waiting" || (old.wait == new.wait && old.touched == new.touched))
        && (!matches!(old.status.as_str(), "working" | "waiting") || old.links == new.links)
    {
        return false;
    }
    old.status == "planned"
        || new.status == "planned"
        || (old.is_open() && !old.snoozed(now))
        || (new.is_open() && !new.snoozed(now))
}

/// Records an edit of `field`, its words before and after.
fn edited(
    item: &mut ItemRecord,
    at: &str,
    field: &str,
    before: Option<String>,
    after: Option<String>,
) {
    let event = item.event(at, "bot", "edited", None);
    event.field = Some(field.to_owned());
    event.before = before;
    event.after = after;
}

impl AgentControl {
    pub(in crate::agentctl::service) fn item_origin(
        &self,
        caller: &ControlTab,
        bot: &str,
    ) -> Option<crate::agentctl::journal::rooms::GroupOrigin> {
        if !self.item_assigner(caller, bot) {
            return None;
        }
        self.group_origin(caller.session_path.as_deref()?, bot)
    }

    pub(in crate::agentctl::service) fn item_assigner(
        &self,
        caller: &ControlTab,
        bot: &str,
    ) -> bool {
        let state = self.host.state();
        Self::item_assigner_in(&self.bots(), &state, caller, bot)
    }

    pub(in crate::agentctl::service) fn item_assigner_in(
        bots: &Bots,
        state: &HostState,
        caller: &ControlTab,
        bot: &str,
    ) -> bool {
        let Some(path) = caller
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())
        else {
            return false;
        };
        state.enabled
            && state.parent_of(&caller.tab_id).is_none()
            && state.tabs.iter().any(|tab| {
                tab.tab_id == caller.tab_id
                    && tab.cwd == caller.cwd
                    && tab.session_path.as_deref() == Some(path)
                    && tab.device.is_none()
                    && !tab.viewing
                    && tab.opened_by_session.is_none()
            })
            && bots.of_folder(&caller.cwd).is_some_and(|board| {
                board.id == bot
                    && !board.paused
                    && board.has_session(path)
                    && !board
                        .workers
                        .iter()
                        .any(|w| w.device.is_none() && w.session == path)
            })
    }

    /// The board bound this exact saved session during its spawn. Links, opener scans and reach grant nothing.
    fn confirm_item_assignment(&self, caller: &ControlTab, args: &ItemArgs) -> R<String> {
        let denied = || {
            Fail::Tool("No current assignment to this session for that item and generation. For another item, open a new session.".into())
        };
        let state = self.host.state();
        let tab = state
            .tabs
            .iter()
            .find(|tab| {
                state.enabled
                    && tab.tab_id == caller.tab_id
                    && tab.session_path == caller.session_path
            })
            .ok_or_else(denied)?;
        let key = args.item.as_deref().ok_or_else(denied)?;
        let generation = args.generation.ok_or_else(denied)?;
        if args.session.is_some() || !self.holds_item(tab, key, generation) {
            return Err(denied());
        }
        if ptc::active() {
            ptc::emit(
                json!({"id": key, "generation": generation}),
                OpStatus::Succeeded,
            );
        }
        Ok(format!(
            "Item {key} generation {generation} held by this session."
        ))
    }

    pub(in crate::agentctl::service) fn holds_item(
        &self,
        tab: &ControlTab,
        key: &str,
        generation: u64,
    ) -> bool {
        let Some(path) = tab.session_path.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        if tab.hidden || tab.viewing || tab.session_moved {
            return false;
        }
        let board = {
            let store = self.items();
            let Some(item) = store.get(key).filter(|item| item.is_open()) else {
                return false;
            };
            if !item.work.as_ref().is_some_and(|work| {
                work.authorized()
                    && work.generation == generation
                    && work.device == tab.device
                    && work.session.as_deref() == Some(path)
            }) {
                return false;
            }
            item.bot.clone()
        };
        self.bots()
            .find(&board)
            .is_some_and(|bot| bot.id == board && !bot.paused)
    }

    /// An item as listed now: its read-time `stale`, `limitUntil` and linked sessions' states.
    pub fn read_item(
        &self,
        state: &HostState,
        bot: Option<&BotRecord>,
        item: &ItemRecord,
        now: f64,
    ) -> ItemRecord {
        // v1 strips authority-only work/mail and caps events to EVENTS_KEPT.
        let mut read = item.v1();
        let (stale, limit, _) = read_facts(state, item, bot, |index, status| {
            read.links[index].state = Some(status.to_owned());
        });
        read.stale = stale.filter(|at| now >= *at).map(|_| true);
        read.limit_until = limit;
        read
    }

    /// Session links that name a tab name its session file once the tab has one (a child an item's session open made
    /// before its first message was written), and any stale `momo-pending-*` link whose managed worker already promoted
    /// to its real native session id heals to that id. Whether anything changed.
    pub fn settle_item_links(&self, state: &HostState) -> bool {
        let mut items = self.items();
        // A restart can happen between accepting the tab id and persisting its
        // first path. Current ids take precedence over aliases from the layout.
        let mut paths = HashMap::new();
        for tab in state
            .tabs
            .iter()
            .filter(|tab| !tab.viewing && !tab.session_moved)
        {
            // A placeholder names no session yet: the tab's own id stays until the CLI names one, because a pending link
            // on a held item reads as its worker's and goes with the heal below (a reviewer's, #762).
            let Some(path) = settled_path(tab) else {
                continue;
            };
            for id in &tab.former_ids {
                if id != path {
                    paths.entry(id.as_str()).or_insert(path);
                }
            }
            if tab.tab_id != path {
                paths.insert(tab.tab_id.as_str(), path);
            }
        }
        let ids = items.linking(paths.keys(), self.now());
        let mut changed = false;
        for id in ids {
            match items.change(&id, |item| {
                for link in &mut item.links {
                    if link.kind == "session"
                        && let Some(&path) = paths.get(link.target.as_str())
                    {
                        path.clone_into(&mut link.target);
                    }
                }
            }) {
                Ok(item) => changed |= item.is_some(),
                Err(error) => eprintln!("[items] could not settle link for {id}: {error}"),
            }
        }
        // Promote active managed `work.session` from a provisional `momo-pending-*` placeholder to the live tab's
        // confirmed native session id (including paired workers whose remote lane cannot write this host's items file),
        // and heal open items whose session link is still pending or a pre-relaunch tab id.
        let promotions: Vec<(String, ItemWork)> = items
            .all_open()
            .filter_map(|item| {
                let work = item.work.as_ref().filter(|w| !w.released)?;
                let live_path = work_tab(state, work)
                    .and_then(|tab| tab.session_path.as_deref())
                    .filter(|path| {
                        !path.is_empty() && !crate::agent::journal::is_pending_native_id(path)
                    })?;
                if !work
                    .session
                    .as_deref()
                    .is_some_and(crate::agent::journal::is_pending_native_id)
                {
                    return None;
                }
                let mut updated = work.clone();
                updated.session = Some(live_path.to_owned());
                Some((item.id.clone(), updated))
            })
            .collect();
        for (id, work) in promotions {
            match items.commit_work(&id, work) {
                Ok(()) => changed = true,
                Err(error) => eprintln!("[items] could not promote work session for {id}: {error}"),
            }
        }
        let heals: Vec<(String, String)> = items
            .all_open()
            .filter_map(|item| {
                let work = item.work.as_ref().filter(|w| !w.released)?;
                let live_path = work_tab(state, work)
                    .and_then(|tab| tab.session_path.as_deref())
                    .or(work.session.as_deref())
                    .filter(|path| {
                        !path.is_empty() && !crate::agent::journal::is_pending_native_id(path)
                    })?;
                let stale = item.links.iter().any(|link| {
                    link.kind == "session"
                        && link.target != live_path
                        && (crate::agent::journal::is_pending_native_id(&link.target)
                            || work.accepted_tab.as_deref() == Some(link.target.as_str()))
                });
                stale.then(|| (item.id.clone(), live_path.to_owned()))
            })
            .collect();
        for (id, live_path) in heals {
            match items.change(&id, |item| {
                let accepted = item.work.as_ref().and_then(|w| w.accepted_tab.clone());
                let already = item
                    .links
                    .iter()
                    .any(|link| link.kind == "session" && link.target == live_path);
                if already {
                    item.links.retain(|link| {
                        !(link.kind == "session"
                            && (crate::agent::journal::is_pending_native_id(&link.target)
                                || accepted.as_deref() == Some(link.target.as_str())))
                    });
                } else {
                    for link in &mut item.links {
                        if link.kind == "session"
                            && (crate::agent::journal::is_pending_native_id(&link.target)
                                || accepted.as_deref() == Some(link.target.as_str()))
                        {
                            live_path.clone_into(&mut link.target);
                        }
                    }
                }
            }) {
                Ok(item) => changed |= item.is_some(),
                Err(error) => eprintln!("[items] could not heal pending link for {id}: {error}"),
            }
        }
        changed
    }

    /// Read final totals before acquiring the item's write lock.
    async fn closing_tokens(&self, ids: &[&str]) -> Vec<(ControlTab, u64)> {
        let state = self.host.state();
        let tabs = {
            let store = self.items();
            let mut seen = HashSet::new();
            ids.iter()
                .filter_map(|id| store.get(id))
                .filter(|i| i.is_open())
                .flat_map(|item| item_sessions(&state, &board_item(&store, item)))
                .filter_map(|(tab, _)| seen.insert(&tab.tab_id).then_some(tab))
                .collect::<Vec<_>>()
        };
        let mut readings = Vec::with_capacity(tabs.len());
        for batch in tabs.chunks(super::items_feed::LIVE_BATCH) {
            readings.extend(
                join::all(
                    batch
                        .iter()
                        .map(|&tab| {
                            join::boxed(async move {
                                (tab.clone(), self.final_worker_tokens(tab).await)
                            })
                        })
                        .collect(),
                )
                .await,
            );
        }
        readings
    }

    /// The pictures `args` shows with its question, copied into this computer's store before the item changes: those of
    /// `ask`, then each of `asks`'. A path in the words of a question is never read here.
    async fn question_images(&self, caller: &ControlTab, args: &ItemArgs) -> R<Vec<ItemImage>> {
        let paths: Vec<String> = args
            .images
            .iter()
            .chain(args.asks.iter().flatten().map(|ask| &ask.images))
            .flatten()
            .cloned()
            .collect();
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let profile = self.bots().profile().map(Path::to_owned);
        let (Some(profile), None) = (profile, &caller.device) else {
            return fail("Images can be attached only from a chat on the bot's own computer.");
        };
        let cwd = caller.cwd.clone();
        tokio::task::spawn_blocking(move || {
            let urls = snapshot_files(&cwd, &profile, &paths).map_err(Fail::Tool)?;
            Ok(paths
                .iter()
                .zip(urls)
                .map(|(path, url)| ItemImage {
                    name: path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
                    url,
                })
                .collect())
        })
        .await
        .map_err(|error| Fail::other(error.to_string()))?
    }

    /// `momo_item`: only a bot's chat (a session in its folder) has items.
    pub async fn item_tool(&self, caller: &ControlTab, args: ItemArgs) -> R<String> {
        if args.scope.is_some() || args.room.is_some() {
            if !matches!(args.action.as_str(), "list" | "show") {
                return fail(
                    "Group boards are read-only. Use scope or room only with list or show. Change only your own items without either selector.",
                );
            }
            if let Some(status) = args.status.as_deref() {
                parse_bot_status(status)?;
            }
            return self.group_board(caller, &args).await;
        }
        if args.action == "claim" {
            return self.confirm_item_assignment(caller, &args);
        }
        let Some(bot) = self.bot_of_folder(&caller.cwd) else {
            return fail("momo_item works in a bot's chat");
        };
        let Some(session) = caller
            .session_path
            .clone()
            .filter(|path| !path.is_empty())
            .or_else(|| bot.home.clone())
        else {
            return fail("This chat has no saved file yet: add items after its first message.");
        };
        let now = self.now();
        let at = iso(now.max(0.0) as u64);
        let requested = args.status.as_deref().map(parse_bot_status).transpose()?;
        let starts =
            args.action == "set" && matches!(requested, Some(("planned" | "working", None)));
        let origin = if args.action == "add" || starts {
            self.item_origin(caller, &bot.id)
        } else {
            None
        };
        if args.action == "add" {
            let title = args.title.as_deref().unwrap_or("").trim().to_owned();
            if title.is_empty() {
                return fail("add needs title.");
            }
            too_long("title", &title, TITLE_MAX)?;
            too_long(
                "description",
                args.description.as_deref().unwrap_or(""),
                DESCRIPTION_MAX,
            )?;
            too_long(
                "done_means",
                args.done_means.as_deref().unwrap_or(""),
                DESCRIPTION_MAX,
            )?;
            let (status, stage) = requested.unwrap_or(("planned", None));
            ptc::writing(self)?;
            let mut store = self.items();
            let after = match args.after.as_deref() {
                Some(key) => predecessor(&store, &bot.id, None, key)?,
                None => None,
            };
            let mut item = ItemRecord {
                after,
                origin,
                id: new_id("item"),
                bot: bot.id.clone(),
                session,
                title,
                description: args.description.clone().filter(|text| !text.is_empty()),
                done_means: args.done_means.clone().filter(|text| !text.is_empty()),
                status: status.to_owned(),
                stage,
                created_at: at.clone(),
                updated_at: at.clone(),
                touched: now,
                version: 1,
                ..ItemRecord::default()
            };
            item.event(
                &at,
                "bot",
                "made",
                Some(args.status.as_deref().unwrap_or(status)),
            );
            let related = related_check(&store, &item);
            let item = store.add(item).map_err(item_store_error)?;
            drop(store);
            self.emit_item(caller, &item);
            // The add reply carries the hint. Let the coordinator finish
            // building its batch before the idle activity asks for a wake.
            self.publish_items(true, false);
            let mut text = format!(
                "Added item #{} “{}” ({}).",
                item.number,
                item.title,
                item.bot_status()
            );
            if let Some(number) = related {
                text.push_str(&format!(
                    "\nCompare open #{number} before dispatch. If the same check, reuse it via momo_item set (title, description, done_means, wait). Cancel only a confirmed duplicate."
                ));
            }
            if item.status == "planned" {
                text.push_str(&self.parallel_hint(caller, Some(&item.id)));
            }
            return Ok(text);
        }
        if args.action == "list" {
            let items: Vec<ItemRecord> = {
                let state = self.host.state();
                let store = self.items();
                store
                    .visible(now)
                    .filter(|item| item.bot == bot.id)
                    .filter(|item| match args.status.as_deref() {
                        Some(status) => item.bot_status() == status,
                        None => item.is_open(),
                    })
                    .map(|item| self.read_item(&state, Some(&bot), item, now))
                    .collect()
            };
            if ptc::active() {
                let mut rows = Vec::new();
                let authorized = self.item_assigner(caller, &bot.id);
                for item in &items {
                    let row = self.item_data(item, authorized);
                    ptc::bounded(&row)?;
                    rows.push(row);
                }
                let mut data = json!({"count":rows.len()});
                data["items"] = Value::Array(rows);
                ptc::emit(data, OpStatus::Succeeded);
            }
            if items.is_empty() {
                return Ok("No items.".to_owned());
            }
            return Ok(items
                .iter()
                .map(|item| format!("{} (id {})", item_line(item), item.id))
                .collect::<Vec<_>>()
                .join("\n"));
        }
        let Some(key) = args.item.as_deref().filter(|key| !key.trim().is_empty()) else {
            return fail(format!("{} needs item (its number or id).", args.action));
        };
        let found = {
            let store = self.items();
            let found = if args.action == "show" {
                store
                    .find(&bot.id, key)
                    .map_err(item_store_error)?
                    .ok_or_else(|| {
                        Fail::Tool(format!(
                            "No item \"{key}\" of the bot {}. momo_item {{\"action\":\"list\"}} lists them.",
                            bot.name
                        ))
                    })?
            } else {
                store.write_address(&bot.id, key).map_err(Fail::Tool)?
            };
            if !found.visible_at(now) {
                return fail(format!(
                    "No item \"{key}\" of the bot {}. momo_item {{\"action\":\"list\"}} lists them.",
                    bot.name
                ));
            }
            found.clone()
        };
        if args.action == "show" {
            let state = self.host.state();
            let mut read = self.read_item(&state, Some(&bot), &found, now);
            if read.evidence.iter().any(|e| e.run.is_some()) {
                let mut rows = std::mem::take(&mut read.evidence);
                read.evidence = tokio::task::spawn_blocking(move || {
                    ItemRecord::refresh_checks(&mut rows);
                    rows
                })
                .await
                .map_err(|e| Fail::other(e.to_string()))?;
            }
            self.emit_item(caller, &found);
            let mut lines = vec![item_line(&read)];
            if let Some(work) = &found.work
                && self.item_assigner(caller, &bot.id)
            {
                lines.push(work.receipt(&found.id));
                if work.authorized()
                    && let Some(id) = work.device.as_deref()
                {
                    match state.device(id) {
                        Some(host) => lines.push(format!(
                            "Worker host: {} ({} at {at}).",
                            host.name,
                            host.state.as_str()
                        )),
                        None => lines.push(format!(
                            "Worker host unavailable at {at}; the claim is retained."
                        )),
                    }
                }
            }
            if let Some(description) = &read.description {
                lines.push(format!("description: {description}"));
            }
            if let Some(done) = &read.done_means {
                lines.push(format!("done means: {done}"));
            }
            for row in &read.evidence {
                lines.push(format!(
                    "evidence: {}",
                    serde_json::to_string(row).expect("item evidence")
                ));
            }
            for link in &read.links {
                lines.push(format!(
                    "link: {} {}{}",
                    link.kind,
                    link.target,
                    link.state
                        .as_deref()
                        .map_or_else(String::new, |state| format!(" ({state})"))
                ));
            }
            let recent = read.events.iter().rev().take(10);
            if let Some(q) = &read.question
                && !q.decisions.is_empty()
                && !q.text.is_empty()
                && !recent.clone().any(|event| event.id == q.id)
            {
                lines.push(format!("Question context: {}", q.text));
            }
            for event in recent {
                lines.push(format!(
                    "{} {} {}{}{}",
                    event.at,
                    event.actor,
                    event.kind,
                    event
                        .text
                        .as_deref()
                        .map_or_else(String::new, |text| format!(": {text}")),
                    event
                        .note
                        .as_deref()
                        .map_or_else(String::new, |note| format!(" ({note})"))
                ));
            }
            if let Some(hint) = episode::proposal(&found, &self.items(), now, false) {
                lines.push(hint);
            }
            return Ok(lines.join("\n"));
        }
        // What every action but add, list and show asks of its arguments, before anything changes.
        let action = args.action.as_str();
        match action {
            "set" => {
                if let Some(title) = &args.title {
                    too_long("title", title, TITLE_MAX)?;
                }
                if let Some(description) = &args.description {
                    too_long("description", description, DESCRIPTION_MAX)?;
                }
                if let Some(ask) = &args.ask {
                    too_long("ask", ask, TEXT_MAX)?;
                }
                if let Some(wait) = &args.wait {
                    too_long("wait", wait, TEXT_MAX)?;
                }
                let asks = args.asks.as_deref().unwrap_or(&[]);
                if asks
                    .iter()
                    .map(|ask| &ask.images)
                    .chain(&args.images)
                    .any(|images| images.len() > IMAGES_MAX)
                {
                    return fail(format!("A question takes up to {IMAGES_MAX} images."));
                }
                if args.images.is_some()
                    && asks.is_empty()
                    && args.ask.as_deref().is_none_or(|ask| ask.trim().is_empty())
                    && found.question.is_none()
                {
                    return fail("images goes with ask or asks.");
                }
                if asks.len() > DECISIONS_MAX {
                    return fail(format!("asks takes up to {DECISIONS_MAX} questions."));
                }
                for ask in asks {
                    if ask.question.trim().is_empty() {
                        return fail("Each of asks needs its question.");
                    }
                    too_long("A question of asks", &ask.question, DECISION_MAX)?;
                    if ask.options.len() > OPTIONS_MAX {
                        return fail(format!("A question takes up to {OPTIONS_MAX} options."));
                    }
                    if ask
                        .recommended
                        .is_some_and(|index| index as usize >= ask.options.len())
                    {
                        return fail("recommended is not one of that question's options.");
                    }
                }
                if matches!(requested, Some((_, Some(_))))
                    && (!asks.is_empty()
                        || args
                            .ask
                            .as_deref()
                            .is_some_and(|ask| !ask.trim().is_empty()))
                {
                    return fail("Ask the owner separately from setting review or merge.");
                }
                for (what, time) in [("until", &args.until), ("snooze_until", &args.snooze_until)] {
                    if let Some(time) = time.as_deref().filter(|time| !time.is_empty())
                        && parse_iso(time).is_none()
                    {
                        return fail(format!("{what} is an ISO time (2026-11-25T09:00:00Z)."));
                    }
                }
            }
            "withdraw" | "self_decide" => {
                if args.question.is_none() {
                    return fail("Name the question id shown on the item.");
                }
                let note = args.note.as_deref().unwrap_or("").trim();
                if note.is_empty() {
                    return fail(
                        "Give a note explaining why the question no longer needs an answer.",
                    );
                }
                too_long("note", note, TEXT_MAX)?;
            }
            "comment" => {
                let text = args.text.as_deref().unwrap_or("");
                if text.trim().is_empty() {
                    return fail("comment needs text.");
                }
                too_long("text", text, TEXT_MAX)?;
            }
            "done" | "cancel" => {
                too_long("note", args.note.as_deref().unwrap_or(""), TEXT_MAX)?;
            }
            "link" => {
                let given: Vec<(&str, &String)> = [
                    ("url", &args.url),
                    ("file", &args.file),
                    ("session", &args.session),
                    ("pr", &args.pr),
                ]
                .into_iter()
                .filter_map(|(kind, value)| {
                    value.as_ref().filter(|v| !v.is_empty()).map(|v| (kind, v))
                })
                .collect();
                if given.len() != 1 {
                    return fail("link takes exactly one of url, file, session or pr.");
                }
            }
            other => return fail(format!("momo_item has no action {other}.")),
        }
        let state = self.host.state();
        let session_link = match (action, args.session.as_deref()) {
            ("link", Some(session)) => {
                let tab = session_tab(&state, session);
                check_session_link(&self.items(), &found.id, session, tab)?;
                let target = tab.map_or(session, |tab| settled_path(tab).unwrap_or(&tab.tab_id));
                let baseline = match tab {
                    Some(tab) => self.worker_baseline(tab).await,
                    None => None,
                };
                Some((
                    target,
                    tab,
                    ItemMeter {
                        start: now as u64,
                        baseline,
                    },
                ))
            }
            _ => None,
        };
        let totals = if matches!(action, "done" | "cancel")
            || (action == "set" && requested.is_some_and(|(status, _)| !is_open(status)))
        {
            self.closing_tokens(&[&found.id]).await
        } else {
            Vec::new()
        };
        ptc::writing(self)?;
        let mut images = if action == "set" {
            self.question_images(caller, &args).await?.into_iter()
        } else {
            Vec::new().into_iter()
        };
        // In the order `question_images` read them: those of `ask`, then each question's.
        let own_images: Option<Vec<ItemImage>> = args
            .images
            .as_ref()
            .map(|paths| images.by_ref().take(paths.len()).collect());
        let attached = own_images.as_ref().map_or(0, Vec::len) + images.len();
        let changed = {
            let mut store = self.items();
            if let Some((target, tab, _)) = session_link {
                check_session_link(&store, &found.id, target, tab)?;
            }
            let after = match (action, args.after.as_deref()) {
                ("set", Some(key)) => Some(predecessor(&store, &bot.id, Some(&found.id), key)?),
                _ => None,
            };
            let after_words = after.as_ref().map(|next| {
                let number_of = |id: &Option<String>| {
                    id.as_deref()
                        .and_then(|id| store.get(id))
                        .map(|item| format!("#{}", item.number))
                };
                (number_of(&found.after), number_of(next))
            });
            if matches!(action, "withdraw" | "self_decide")
                && store
                    .get(&found.id)
                    .and_then(|i| i.question.as_ref())
                    .map(|q| q.id)
                    != args.question
            {
                return fail(QUESTION_CHANGED);
            }
            let canceling = action == "cancel"
                || (action == "set" && matches!(requested, Some(("canceled", _))));
            let shared = canceling
                && store
                    .get(&found.id)
                    .is_some_and(|row| store.other_worker_user(row, &[]));
            let changed = store.change(&found.id, |item| {
                let before = item.bot_status().to_owned();
                let mut note: Option<String> = None;
                match action {
                    "set" => {
                        if let Some(title) = args
                            .title
                            .as_deref()
                            .map(str::trim)
                            .filter(|t| !t.is_empty() && *t != item.title)
                        {
                            let was = std::mem::replace(&mut item.title, title.to_owned());
                            edited(item, &at, "title", Some(was), Some(title.to_owned()));
                        }
                        if let Some(description) = &args.description {
                            let next = Some(description.clone()).filter(|d| !d.is_empty());
                            if next != item.description {
                                let was = std::mem::replace(&mut item.description, next.clone());
                                edited(item, &at, "description", was, next);
                            }
                        }
                        if let Some(done) = &args.done_means {
                            let next = Some(done.clone()).filter(|d| !d.is_empty());
                            if next != item.done_means {
                                let was = std::mem::replace(&mut item.done_means, next.clone());
                                edited(item, &at, "doneMeans", was, next);
                            }
                        }
                        let decisions: Vec<ItemDecision> = args
                            .asks
                            .iter()
                            .flatten()
                            .map(|ask| ItemDecision {
                                question: ask.question.trim().to_owned(),
                                options: ask.options.clone(),
                                recommended: ask.recommended,
                                multi: ask.multi,
                                images: images.by_ref().take(ask.images.len()).collect(),
                            })
                            .collect();
                        let context = args
                            .ask
                            .as_deref()
                            .map(str::trim)
                            .filter(|ask| !ask.is_empty());
                        if context.is_some() || !decisions.is_empty() {
                            let text = context.unwrap_or("").to_owned();
                            let words = if decisions.is_empty() {
                                text.clone()
                            } else {
                                ask_words(&text, &decisions)
                            };
                            item.event(&at, "bot", "asked", Some(&words));
                            let single = decisions.is_empty();
                            // A new ask gets the id of its event as the store saves it.
                            item.question = Some(ItemQuestion {
                                text,
                                options: if single {
                                    args.options.clone().unwrap_or_default()
                                } else {
                                    Vec::new()
                                },
                                recommended: if single { args.recommended } else { None },
                                id: 0,
                                decisions,
                                images: own_images.unwrap_or_default(),
                            });
                            item.status = "needs_you".to_owned();
                        } else if let Some(question) = item.question.as_mut() {
                            if let Some(options) = &args.options {
                                question.options = options.clone();
                            }
                            if args.recommended.is_some() {
                                question.recommended = args.recommended;
                            }
                            if let Some(images) = own_images {
                                question.images = images;
                            }
                        }
                        if let Some(wait) =
                            args.wait.as_deref().filter(|wait| !wait.trim().is_empty())
                        {
                            item.wait = Some(ItemWait {
                                text: wait.to_owned(),
                                until: args.until.clone().filter(|until| !until.is_empty()),
                                at: Some(at.clone()),
                            });
                            note = Some(wait.to_owned());
                            if args.status.is_none() {
                                item.status = "waiting".to_owned();
                            }
                        }
                        if let Some((status, stage)) = requested {
                            // A new start in Home must not inherit an old group
                            // destination. A still-bound worker keeps its generation.
                            if starts
                                && (status != before || origin.is_none())
                                && item.work.as_ref().is_none_or(|w| w.released)
                            {
                                item.origin = origin;
                            }
                            item.status = status.to_owned();
                            item.stage = stage;
                        }
                        if let Some(next) = &after
                            && *next != item.after
                        {
                            item.after = next.clone();
                            let (was, now_words) = after_words.clone().unwrap_or_default();
                            edited(item, &at, "after", was, now_words);
                        }
                        if let Some(snooze) = &args.snooze_until {
                            let until = Some(snooze.clone()).filter(|s| !s.is_empty());
                            if until != item.snoozed_until {
                                item.snoozed_until = until.clone();
                                match until {
                                    Some(until) => {
                                        item.event(&at, "bot", "snoozed", Some(&until));
                                    }
                                    None => {
                                        item.event(&at, "bot", "unsnoozed", None);
                                    }
                                }
                            }
                        }
                    }
                    "withdraw" | "self_decide" => {
                        let kind = if action == "withdraw" {
                            "withdrawn"
                        } else {
                            "self_decided"
                        };
                        item.event(&at, "bot", kind, args.note.as_deref().map(str::trim))
                            .question = args.question;
                        item.status = "working".to_owned();
                    }
                    "comment" => {
                        item.event(&at, "bot", "commented", args.text.as_deref());
                    }
                    "done" | "cancel" => {
                        item.status = if action == "done" { "done" } else { "canceled" }.to_owned();
                        item.close_note = args.note.clone().filter(|note| !note.is_empty());
                        note = item.close_note.clone();
                    }
                    "link" => {
                        let (kind, target) = if let Some((session, _, _)) = session_link {
                            ("session", session.to_owned())
                        } else if let Some(url) = args.url.clone().filter(|v| !v.is_empty()) {
                            ("url", url)
                        } else if let Some(file) = args.file.clone().filter(|v| !v.is_empty()) {
                            ("file", file)
                        } else {
                            ("pr", args.pr.clone().unwrap_or_default())
                        };
                        if !item
                            .links
                            .iter()
                            .any(|link| link.kind == kind && link.target == target)
                        {
                            item.links.push(ItemLink {
                                kind: kind.to_owned(),
                                target: target.clone(),
                                device: session_link.and_then(|(_, tab, _)| tab?.device.clone()),
                                meter: session_link.map(|(_, _, meter)| meter),
                                ..ItemLink::default()
                            });
                        }
                        item.event(&at, "bot", "linked", Some(&target));
                    }
                    _ => {}
                }
                for (tab, tokens) in &totals {
                    keep_tokens(item, tab, *tokens);
                }
                settle_status(item, &before, &at, now, "bot", note.as_deref(), shared);
                item.version += 1;
                item.updated_at = at.clone();
                item.touched = now;
            });
            let Some(changed) = changed.map_err(item_store_error)? else {
                return fail("That item is gone.");
            };
            changed
        };
        self.emit_item(caller, &changed);
        self.stop_revoked_worker(&changed);
        if matches!(changed.status.as_str(), "done" | "canceled") && changed.status != found.status
        {
            let state = self.host.state();
            let mut children = Vec::new();
            if let Some(work) = &changed.work
                && let Some(tab_id) = worker_tab(&state, work)
                    .map(|tab| tab.tab_id.clone())
                    .or_else(|| work.accepted_tab.clone())
            {
                self.mem().collected.insert(tab_id.clone());
                children.push(tab_id);
            }
            // Follow-up reviewers have session links but never own the assignment.
            // Only schedule a normal sweep for a verified spawn, never grant collection by link.
            for (tab, _) in item_sessions(&state, &changed) {
                if tab.agent_worker
                    && !children.contains(&tab.tab_id)
                    && self.worker_link(tab).candidate()
                {
                    children.push(tab.tab_id.clone());
                }
            }
            for child in children {
                self.retire_worker(caller, &child).await;
            }
            // A worker whose tab closed before its item did has only its saved session left (#602).
            let control = self.clone();
            tokio::spawn(async move { control.retire_stored_workers().await });
        }
        if !changed.is_open() && is_open(&found.status) {
            let _lifecycle = self.bot_moves.read().await;
            self.journal_line(&bot.id, &closing_line(&changed, &at), &at);
        }
        if !changed.is_open() && changed.status != found.status {
            self.after_items_closed(std::slice::from_ref(&changed.id))
                .await;
        }
        self.items_changed(context_changed(&found, &changed, now));
        let mut result = format!("Item {}", item_line(&changed).trim_start_matches("- "));
        if attached > 0 {
            result.push_str(&format!("\nImages shown with the question: {attached}."));
        }
        if changed.status == "done" && found.status != "done" {
            if let Some(hint) = episode::proposal(&changed, &self.items(), now, false) {
                result.push('\n');
                result.push_str(&hint);
            }
            result.push_str(&self.parallel_hint(caller, None));
        }
        Ok(result)
    }

    pub(in crate::agentctl::service) fn release_revoked_worker(&self, id: &str, generation: u64) {
        let released = {
            let mut store = self.items();
            if let Some(mut work) = store.get(id).and_then(|item| item.work.clone())
                && work.generation == generation
                && work.revoked
                && !work.released
            {
                work.released = true;
                match store.commit_work(id, work) {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!("[items] worker release not saved: {error}");
                        false
                    }
                }
            } else {
                false
            }
        };
        if released {
            let refresh = self
                .items()
                .get(id)
                .is_some_and(|item| matches!(item.status.as_str(), "planned" | "working"));
            self.items_changed(refresh);
        }
    }

    // An item's work receipt lives in current_json, even after the item ages
    // out of the board. Never infer exit from the board filter or age alone.
    fn inactive_worker(
        &self,
        state: &HostState,
        item: &ItemRecord,
        work: &ItemWork,
        moving: bool,
        closing: Option<(&str, &super::super::types::ReleasedSession)>,
    ) -> bool {
        let device = work.device.as_deref();
        let accepted = work.accepted_tab.as_deref();
        let path = work.session.as_deref();
        if device.is_some_and(|id| {
            state
                .device(id)
                .is_none_or(|d| d.state != DeviceState::Online)
                || !state.summaries_known(device)
        }) || path
            .is_some_and(|p| p.is_empty() || crate::agent::journal::is_pending_native_id(p))
            || accepted == Some("")
            || self
                .mem()
                .item_stops
                .contains_key(&(item.id.clone(), work.generation))
        {
            return false;
        }
        if let Some((tab, session)) = closing
            && (session.device != work.device
                || Some(session.path.as_str()) != path
                || work
                    .accepted_tab
                    .as_ref()
                    .is_none_or(|id| id != tab && !session.former_ids.contains(id)))
        {
            return false;
        }
        // A paired open always accepts item-<effect>. An unbound receipt
        // with a different tab cannot be checked against the host reliably.
        if paired_rollback_device(work).is_some()
            && accepted.is_some_and(|id| id.strip_prefix("item-") != Some(work.effect_key.as_str()))
        {
            return false;
        }
        let ended = matches!(item.status.as_str(), "done" | "canceled");
        // Preserve #1430's exception for an idle paired holder. A local
        // ready tab or any live reservation always retains its assignment.
        let idle_ok = device.is_some()
            && paired_rollback_device(work).is_none()
            && closing.is_none()
            && (ended || (moving && item.status == "waiting"));
        if worker_still_present(state, work, idle_ok, closing.map(|(tab, _)| tab)) {
            return false;
        }
        // A deliberate pause or an interrupted working turn may resume.
        // Outside an explicit move, require its own close or deletion receipt.
        ended
            || moving
            || closing.is_some()
            || work.session.is_none()
            || paired_rollback_device(work).is_some()
            || item.status == "planned"
            || item.status == "waiting"
                && item.wait.as_ref().is_none_or(|w| w.text != PAUSED_WORKER)
            || path.is_some_and(|path| {
                state.deleted_at_path(path, device).is_some()
                    || self.fates().of(path, device).is_some_and(|f| {
                        work.accepted_tab
                            .as_ref()
                            .is_some_and(|id| f.session.ids.contains(id))
                    })
            })
    }

    fn inactive_assignments<'a>(
        &self,
        workers: impl Iterator<Item = (&'a ItemRecord, &'a ItemWork)>,
        moving: bool,
        closing: Option<(&str, &super::super::types::ReleasedSession)>,
    ) -> Vec<(String, ItemWork)> {
        let state = self.host.state();
        let starts = item_starts(self);
        workers
            .filter(|(item, work)| {
                !starts.contains_key(&item.id)
                    && self.inactive_worker(&state, item, work, moving, closing)
            })
            .map(|(item, work)| (item.id.clone(), work.clone()))
            .collect()
    }

    pub(super) async fn reconcile_worker_exits(
        &self,
        moving: Option<&std::collections::BTreeSet<String>>,
    ) {
        let candidates = {
            let store = self.items();
            let pending = store.held_workers().filter(|(item, work)| {
                (work.device.is_none() || paired_rollback_device(work).is_some())
                    && moving.is_none_or(|bots| bots.contains(&item.bot))
            });
            self.inactive_assignments(pending, moving.is_some(), None)
        };
        self.release_inactive_workers(candidates, moving.is_some())
            .await;
    }

    // The desktop waits for the session's pending exits, even if the tab is already gone.
    async fn worker_root_exited(&self, tab: Option<&str>, path: &str) -> bool {
        let exit = self
            .host
            .ask::<()>("exited", json!({"tabId":tab,"session":path}));
        matches!(
            tokio::time::timeout(std::time::Duration::from_secs(35), exit).await,
            Ok(Ok(()))
        )
    }

    // Observe a pending exit and its tagged descendants without terminating
    // anything. Never hold the item journal across a host or process query.
    async fn local_worker_gone(&self, work: &ItemWork) -> bool {
        if let Some(path) = &work.session
            && !self
                .worker_root_exited(work.accepted_tab.as_deref(), path)
                .await
        {
            return false;
        }
        match work.process_tag.as_deref() {
            Some(tag) => crate::procs::item_worker_gone(tag).await,
            None => true,
        }
    }

    async fn release_inactive_workers(&self, candidates: Vec<(String, ItemWork)>, moving: bool) {
        let mut changed = false;
        for (id, work) in candidates {
            let still_inactive = |store: &Items| {
                store.get(&id).is_some_and(|item| {
                    item.work.as_ref() == Some(&work)
                        && !item_starts(self).contains_key(&id)
                        && self.inactive_worker(&self.host.state(), item, &work, moving, None)
                })
            };
            let rollback = paired_rollback_device(&work);
            if let Some(device) = rollback {
                // Earlier candidates may have waited on another host. Check
                // again before asking this host to abort the exact effect.
                {
                    let Ok(_guard) = self.bot_moves.try_read() else {
                        continue;
                    };
                    if !still_inactive(&self.items()) {
                        continue;
                    }
                }
                match self
                    .discard_paired_item_tree(device, &work.effect_key, None)
                    .await
                {
                    Ok(Some(_)) => {}
                    // Older hosts reported a missing receipt as a tool error.
                    // Only an unaccepted reservation can rely on that reply.
                    Err(error)
                        if work.accepted_tab.is_none()
                            && work.session.is_none()
                            && super::super::paired_item::missing_receipt(&error) => {}
                    _ => continue,
                }
            } else if work.device.is_none() {
                // A close can take over while an earlier candidate awaits its host.
                if !still_inactive(&self.items()) {
                    continue;
                }
                if !self.local_worker_gone(&work).await {
                    continue;
                }
            }
            // OpeningItem registers its flight under bot_moves after saving
            // the reservation. Recheck the exact generation and live host too.
            let Ok(_guard) = self.bot_moves.try_read() else {
                continue;
            };
            let mut store = self.items();
            if !still_inactive(&store) {
                continue;
            }
            let discarded = rollback.is_some();
            if Self::release_assignment(&mut store, &id, work) {
                changed = true;
                if discarded && let Err(error) = self.artifacts.relock().observe(&id, None) {
                    eprintln!("[items] cannot settle paired rollback: {}", error.message());
                }
            }
        }
        if changed {
            self.items_changed(true);
        }
    }

    fn release_assignment(store: &mut Items, id: &str, mut work: ItemWork) -> bool {
        // Revocation applies to a session, including a legacy shared one.
        if !store
            .get(id)
            .is_some_and(|item| store.other_worker_user(item, &[]))
        {
            work.revoked = true;
        }
        work.rollback_pending = false;
        work.released = true;
        match store.commit_work(id, work) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("[items] worker release not saved: {error}");
                false
            }
        }
    }

    pub(in crate::agentctl::service) fn reconcile_remote_workers(
        &self,
        closing: Option<(&str, &super::super::types::ReleasedSession)>,
        moving: Option<&std::collections::BTreeSet<String>>,
    ) {
        let Ok(_guard) = self.bot_moves.try_read() else {
            return;
        };
        let mut store = self.items();
        let remote = store.held_workers().filter(|(item, work)| {
            work.device.is_some()
                && paired_rollback_device(work).is_none()
                && moving.is_none_or(|bots| bots.contains(&item.bot))
        });
        let changes = self.inactive_assignments(remote, moving.is_some(), closing);
        let mut changed = false;
        for (id, work) in changes {
            changed |= Self::release_assignment(&mut store, &id, work);
        }
        drop(store);
        if changed {
            self.items_changed(true);
        }
    }

    /// Confirmed teardown can outlive the process that recorded it. Repair old releases
    /// in the same pass as new ones.
    pub(super) fn recover_released_workers(&self) -> std::io::Result<()> {
        self.reconcile_remote_workers(None, None);
        let state = self.host.state();
        let now = self.now();
        let bots = self.bots();
        let mut store = self.items();
        let mut changes = Vec::new();
        let mut mails = Vec::new();
        for row in store.all_open() {
            let Some(work) = row.work.as_ref().filter(|work| {
                work.released && work.revoked && !work.review && work.device.is_none()
            }) else {
                continue;
            };
            let Some(session) = work.session.as_deref() else {
                continue;
            };
            if !row.recovery_enabled(&bots, now)
                || row.transfer_handoff(work)
                || worker_tab(&state, work).is_some()
                || has_active_session(&state, row)
            {
                continue;
            }
            let last = store.last_worker_report(&row.id, work)?;
            let mut item = row.clone();
            if last.as_deref() == Some("done") {
                item.reconcile_worker(now, None);
            } else if last.as_deref() == Some("blocked") {
                // A failed turn already alerted the bot before the tab closed.
                item.reconcile_worker(now, Some(WORKER_CLOSED));
            } else {
                let report = format!("released-{}-{}", row.id, work.generation);
                let text = format!("Item #{} has no worker. {WORKER_CLOSED}", item.number);
                let mail =
                    blocked_worker_mail(&mut item, session, &report, &text, WORKER_CLOSED, now);
                mails.push((work.requested_by.clone(), mail));
            }
            changes.push(item);
        }
        if !changes.is_empty() {
            store.commit_owner_scoped(changes, None, None, &mails, &[], &[])?;
            drop(store);
            drop(bots);
            self.items_changed(false);
        }
        Ok(())
    }

    fn local_worker_tab<'a>(state: &'a HostState, work: &ItemWork) -> Option<&'a ControlTab> {
        worker_tab(state, work).filter(|tab| tab.device.is_none())
    }

    pub(in crate::agentctl::service) fn stop_revoked_worker(
        &self,
        item: &ItemRecord,
    ) -> Option<Flight<()>> {
        self.start_worker_stop(&item.id, item.work.as_ref()?, None)
    }

    pub(in crate::agentctl::service) fn start_worker_stop(
        &self,
        id: &str,
        work: &ItemWork,
        closed_tab: Option<&str>,
    ) -> Option<Flight<()>> {
        if !work.revoked || work.released || work.device.is_some() {
            return None;
        }
        let key = (id.to_owned(), work.generation);
        let flight = {
            let mut mem = self.mem();
            if let Some(started) = mem.item_stops.get(&key) {
                return Some(started.clone());
            }
            if mem.item_opens.contains_key(id) && work.accepted_tab.is_none() {
                return None;
            }
            let flight = Flight::new();
            mem.item_stops.insert(key.clone(), flight.clone());
            flight
        };
        // Revocation can precede process exit by seconds, or match a restored tab by path.
        let state = self.host.state();
        if closed_tab.is_none()
            && let Some(tab) = Self::local_worker_tab(&state, work)
            && let Some(parent) = state.parent_of(&tab.tab_id)
        {
            self.mailbox.answer_if(&tab.tab_id, parent, |_| true);
            self.host.review_changed(parent);
        }
        let ctl = self.clone();
        let work = work.clone();
        let closed_tab = closed_tab.map(str::to_owned);
        let stopped = flight.clone();
        tokio::spawn(async move {
            let _guard = stopped.guard();
            let confirmed = if let Some(tab) = closed_tab {
                ctl.confirm_closed_worker_exit(&tab, &work).await
            } else {
                tokio::time::timeout(
                    std::time::Duration::from_secs(35),
                    ctl.confirm_worker_exit(&key.0, &work),
                )
                .await
                    == Ok(true)
            };
            if confirmed {
                ctl.release_revoked_worker(&key.0, key.1);
            }
            ctl.mem().item_stops.remove(&key);
            stopped.settle(());
        });
        Some(flight)
    }

    // Closing a view is not proof of exit. Never stop a reopened lane.
    async fn confirm_closed_worker_exit(&self, tab: &str, work: &ItemWork) -> bool {
        let Some(path) = &work.session else {
            return false;
        };
        self.worker_root_exited(Some(tab), path).await
            && !self
                .host
                .state()
                .tabs
                .iter()
                .any(|t| t.device.is_none() && t.session_path.as_ref() == Some(path))
            && Self::finish_worker_tag(work.process_tag.as_deref()).await
    }

    async fn confirm_worker_exit(&self, id: &str, work: &ItemWork) -> bool {
        let state = self.host.state();
        let observed = Self::local_worker_tab(&state, work);
        let tab_tag = observed.and_then(|tab| tab.process_tag.as_ref());
        if let (Some(current), Some(saved)) = (tab_tag, &work.process_tag)
            && current != saved
        {
            // A reopened native tab owns a fresh tag. Confirm the old group separately, and require
            // the durable session identity before treating the new lane as this generation's worker.
            if work.session.is_none()
                || observed.and_then(|tab| tab.session_path.as_ref()) != work.session.as_ref()
                || state
                    .tabs
                    .iter()
                    .any(|tab| tab.process_tag.as_ref() == Some(saved))
                || !Self::finish_worker_tag(Some(saved)).await
            {
                return false;
            }
        }
        let tag = tab_tag.or(work.process_tag.as_ref());
        let dormant = |tab: &ControlTab| {
            matches!(tab.status, TabStatus::Asleep | TabStatus::Exited)
                && !tab
                    .lane_tab
                    .as_deref()
                    .is_some_and(crate::sidecar::has_live_lane)
        };
        let Some(tab) = observed.filter(|tab| !dormant(tab)) else {
            // A close may still be reaping its root, or a restored tab may never have opened a lane.
            if self.mem().item_opens.contains_key(id) {
                return false;
            }
            let tab_id = observed.map(|t| &t.tab_id).or(work.accepted_tab.as_ref());
            if let Some(tab_id) = tab_id
                && self
                    .host
                    .ask::<()>("exited", json!({"tabId":tab_id,"session":work.session}))
                    .await
                    .is_err()
            {
                return false;
            }
            if !Self::finish_worker_tag(tag.map(String::as_str)).await {
                return false;
            }
            return Self::local_worker_tab(&self.host.state(), work).is_none_or(|now| {
                observed.is_some_and(|old| {
                    old.tab_id == now.tab_id
                        && old.session_path == now.session_path
                        && old.process_tag == now.process_tag
                        && dormant(now)
                })
            });
        };
        let Some(lane) = &tab.lane_tab else {
            return false;
        };
        let Some(receipt) =
            crate::sidecar::revoke_item_worker(lane, id, work.generation, work.session.clone())
                .await
        else {
            return false;
        };
        let Some(tag) = tag else {
            return receipt.await == Ok(true);
        };
        let ended = self.host.ask::<bool>(
            "endWorkerProcesses",
            json!({"tab":tab.tab_id,"lane":lane,"tag":tag,"session":work.session}),
        );
        let (exited, groups, ended) =
            tokio::join!(receipt, crate::procs::stop_worker_groups(tag), ended);
        exited == Ok(true)
            && groups
            && ended.unwrap_or(false)
            && crate::procs::finish_closed_worker(tag).await
    }

    // Older assignments have no tag. Their root exit is confirmed by the caller.
    async fn finish_worker_tag(tag: Option<&str>) -> bool {
        match tag {
            Some(tag) => crate::procs::finish_closed_worker(tag).await,
            None => true,
        }
    }

    /// Both bot and owner closes arrive here after commit. A worker can
    /// have disappeared before the item closed, with no more exit events.
    async fn after_items_closed(&self, finished: &[String]) {
        if finished.is_empty() {
            return;
        }
        let candidates = {
            let store = self.items();
            let closed = finished.iter().filter_map(|id| {
                let item = store.get(id).filter(|row| !row.is_open())?;
                let work = item.work.as_ref().filter(|work| !work.released)?;
                Some((item, work))
            });
            self.inactive_assignments(closed, false, None)
        };
        self.release_inactive_workers(candidates, false).await;

        // Cancellation leaves the dependency intact. Tell the coordinator
        // which links need a decision, including after an owner batch commits.
        let mut ready: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        let mut blocked = std::collections::BTreeMap::<_, Vec<String>>::new();
        {
            let bots = self.bots();
            let store = self.items();
            for item in store.all_open() {
                let Some(first) = item
                    .after
                    .as_ref()
                    .filter(|id| finished.contains(id))
                    .and_then(|id| store.get(id))
                else {
                    continue;
                };
                let bot = bots.find(&item.bot);
                let home = bot
                    .and_then(|bot| bot.home.as_ref())
                    .unwrap_or(&item.session);
                match first.status.as_str() {
                    "done" => {
                        let chat = if item.status == "planned"
                            || bot.is_some_and(|bot| bot.is_room_chat(&item.session))
                        {
                            home
                        } else {
                            &item.session
                        };
                        ready.entry(chat.clone()).or_default().push(item.id.clone());
                    }
                    "canceled" => {
                        let line = if first.group_origin() == item.group_origin() {
                            format!(
                                "#{} was canceled. #{} is still blocked.",
                                first.number, item.number
                            )
                        } else {
                            format!("#{} is still blocked by a canceled item.", item.number)
                        };
                        blocked
                            .entry((home.clone(), item.group_origin().cloned()))
                            .or_default()
                            .push(line);
                    }
                    _ => {}
                }
            }
        }
        for ((session, origin), lines) in blocked {
            let text = format!(
                "{}\nUse momo_item set with after: \"\" to start the blocked work, or cancel it too.",
                lines.join("\n")
            );
            let mut mail = Mail::new(
                &new_id("item-blocked"),
                "momo",
                "Momo",
                "",
                MailKind::Note,
                &text,
                self.now(),
            );
            mail.group_origin = origin;
            self.mail_session(&session, mail, true).await;
        }
        for (session, items) in ready {
            self.wake_ready(&session, items).await;
        }
    }

    pub fn items_changed(&self, context: bool) {
        self.publish_items(context, true);
    }

    fn publish_items(&self, context: bool, nudge: bool) {
        self.items().cancel_stale_finishes();
        self.arrived.notify_waiters();
        self.items_v2_changed(false, context);
        self.legacy_bots_changed();
        if context {
            self.schedule_bot_pass(nudge);
        }
    }

    /// The owner opened a bot's Items tab (`BotsRequest` `itemsOpened`): what its items hold now is seen.
    pub(super) fn items_opened(&self, key: &str, exact: bool) -> R<()> {
        let mut bots = self.bots();
        let Some(bot) = bots.find(key).filter(|b| !exact || b.id == key) else {
            return fail("No such bot on this computer.");
        };
        let newest = if exact {
            self.items().latest_event(&bot.id)
        } else {
            self.items().newest_event(&bot.id, self.now())
        };
        if newest > bot.items_seen {
            let id = bot.id.clone();
            bots.change(&id, |record| record.items_seen = newest);
            drop(bots);
            self.items_v2_changed(true, false);
            self.legacy_bots_changed();
        }
        Ok(())
    }

    /// Whether `worker` worked on items and all of them are closed: its opener has taken the result.
    pub(super) fn work_closed(&self, worker: &ControlTab) -> bool {
        let targets = [Some(&worker.tab_id), worker.session_path.as_ref()];
        let store = self.items();
        let linked = store.linking(targets.into_iter().flatten(), self.now());
        !linked.is_empty()
            && linked.iter().all(|id| {
                let item = store.get(id);
                item.is_some_and(|item| matches!(item.status.as_str(), "done" | "canceled"))
            })
    }

    /// Item numbers (`#N`, sorted ascending) of `working` items currently linked to `caller`, formatted as a board-sync
    /// reminder for a `done` report mail.
    pub fn working_item_done_reminder(&self, caller: &ControlTab) -> Option<String> {
        let path = caller.session_path.as_deref().filter(|p| !p.is_empty());
        let mut targets = vec![caller.tab_id.as_str()];
        if let Some(path) = path {
            targets.push(path);
        }
        let store = self.items();
        let mut numbers: Vec<u32> = store
            .linking(&targets, self.now())
            .into_iter()
            .filter_map(|id| {
                let item = store.get(&id)?;
                if item.status != "working" {
                    return None;
                }
                accepts_report(&store, item, caller).then_some(item.number)
            })
            .collect();
        numbers.sort_unstable();
        numbers.dedup();
        if numbers.is_empty() {
            return None;
        }
        let refs = numbers
            .iter()
            .map(|n| format!("#{n}"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "보고 당시 연결된 아이템 {refs}은 working 상태였습니다. 이미 처리된 항목은 건너뛰세요. {FINISH_REMINDER}"
        ))
    }

    /// A missing checkout can prevent the worker tab from ever existing. Resolve its
    /// assigning chat from the current durable assignment, never from a marker's opener.
    /// Save the blocked event and mail together before the marker can be discarded.
    pub fn worker_resume_failed(
        &self,
        session: &str,
        started_at: f64,
        reason: &str,
    ) -> std::io::Result<()> {
        self.record_worker_failure(session, started_at, reason, None)
            .map(|_| ())
    }

    /// A live watch and restart recovery must not wake the same assignment twice.
    /// False leaves unbound workers on the ordinary watch delivery path.
    pub(super) fn record_worker_failure(
        &self,
        session: &str,
        started_at: f64,
        reason: &str,
        watched: Option<&ControlTab>,
    ) -> std::io::Result<bool> {
        let now = self.now();
        let bots = self.bots();
        let mut store = self.items();
        // A previous version could have revoked *and* released the generation
        // during quit. Report that failure only while it is still the item's
        // latest assignment. A closed item or a successor never gets the alert.
        let Some((row, work)) = store.all_open().find_map(|row| {
            let work = row.work.as_ref()?;
            (work.device.is_none()
                && work.session.as_deref() == Some(session)
                && (!work.released || work.revoked)
                && watched.is_none_or(|tab| matches_work(tab, work)))
            .then_some((row, work))
        }) else {
            return Ok(false);
        };
        if watched.is_some() && matches!(row.bot_status(), "review" | "merge" | "planned") {
            return Ok(false);
        }
        if !row.recovery_enabled(&bots, now) {
            return Ok(true);
        }
        drop(bots);
        let report = format!(
            "resume-{}-{}-{}",
            row.id,
            work.generation,
            started_at.to_bits()
        );
        if work.released
            && matches!(
                store.last_worker_report(&row.id, work)?.as_deref(),
                Some("done" | "blocked")
            )
        {
            return Ok(true);
        }
        if row.events.iter().any(|event| {
            event.report.as_ref() == Some(&report)
                || (event.kind == "worker"
                    && event.link.as_deref() == Some(session)
                    && event.state.as_deref() == Some("done")
                    && parse_iso(&event.at).is_some_and(|at| at >= started_at))
        }) {
            return Ok(true);
        }
        let mut item = row.clone();
        let parent = work.requested_by.clone();
        let detail = super::super::js::one_line(reason, 600);
        let text = if watched.is_some() {
            format!("Item #{} remains unfinished. {detail}", item.number)
        } else {
            format!(
                "Item #{} remains unfinished. Momo could not resume worker {} after restart. {detail}",
                item.number,
                work.accepted_tab.as_deref().unwrap_or(session),
            )
        };
        let mail = blocked_worker_mail(&mut item, session, &report, &text, &text, now);
        let refresh = row.status != item.status;
        store.commit_owner_scoped(vec![item], None, None, &[(parent.clone(), mail)], &[], &[])?;
        drop(store);
        self.items_changed(refresh);
        let control = self.clone();
        tokio::spawn(async move {
            control.deliver_item_mail(&parent).await;
        });
        Ok(true)
    }

    pub(in crate::agentctl::service) fn review_subject(
        &self,
        reviewer: &ControlTab,
        opener: &str,
        sibling: Option<&ControlTab>,
    ) -> Option<ControlTab> {
        let pin = self.skills.relock().review_pin(&reviewer.tab_id);
        let Some((session, target)) = pin else {
            // An explicit sibling can be reviewed without a board assignment.
            // Never infer a managed holder from a current link or a tab alone.
            return sibling
                .filter(|tab| {
                    tab.tab_id != reviewer.tab_id && self.worker_item_finished(tab).is_none()
                })
                .cloned();
        };
        if reviewer.session_moved
            || session
                .as_deref()
                .is_some_and(|id| !same_worker_session(reviewer, id))
        {
            return None;
        }
        let state = self.host.state();
        let items = self.items();
        let work = target.current(items.get(&target.item)?)?;
        let holder = work_tab(&state, work)?;
        if !same_worker_session(holder, &target.session)
            || holder.tab_id == reviewer.tab_id
            || state.parent_of(&holder.tab_id) != Some(opener)
            || sibling.is_some_and(|tab| tab.tab_id != holder.tab_id)
        {
            return None;
        }
        Some(holder.clone())
    }

    /// A session an item links reported to its opener that it is done or blocked: the item's Activity says so.
    pub async fn item_worker_report(
        &self,
        caller: &ControlTab,
        kind: &str,
        text: &str,
        report: &str,
        checks: Option<&[ReportCheck]>,
    ) -> R<()> {
        let path = caller.session_path.clone().filter(|path| !path.is_empty());
        let mut targets = vec![caller.tab_id.as_str()];
        if let Some(path) = path.as_deref() {
            targets.push(path);
        }
        let now = self.now();
        let bindings = {
            let store = self.items();
            store
                .linking(&targets, now)
                .into_iter()
                .filter_map(|id| {
                    let item = store.get(&id)?;
                    (item.is_open() && accepts_report(&store, item, caller))
                        .then(|| (id, (item.evidence_generation(), item.specification())))
                })
                .collect::<HashMap<_, _>>()
        };
        if bindings.is_empty() {
            return Ok(());
        }
        let runs = if let Some(tag) = caller
            .process_tag
            .clone()
            .filter(|_| caller.device.is_none() && kind != "review")
        {
            let scope = self
                .home_turn(caller)
                .ok()
                .and_then(|turn| turn.shell_scope());
            tokio::task::spawn_blocking(move || Receipts::read().for_lane(&tag, scope.as_deref()))
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let checks = checks.unwrap_or_default();
        let checked =
            (!checks.is_empty() && kind == "done").then(|| checks.iter().all(|c| c.passed));
        let tokens = if kind == "review" {
            0
        } else {
            self.final_worker_tokens(caller).await
        };
        let mut store = self.items();
        // A late result is not the item's: one closed meanwhile (the owner stopped it), or one whose work moved on
        // from this worker (released, or a newer generation holds it) keeps its state (Orca's stale-result rule).
        let ids: Vec<String> = store
            .linking(&targets, now)
            .into_iter()
            .filter(|id| {
                store.get(id).is_some_and(|item| {
                    item.is_open()
                        && accepts_report(&store, item, caller)
                        && bindings.get(id).is_some_and(|(generation, _)| {
                            *generation == item.evidence_generation()
                        })
                })
            })
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let link = path.unwrap_or_else(|| caller.tab_id.clone());
        let mut changed = false;
        let mut refresh = false;
        let result = ids.into_iter().try_for_each(|id| {
            // The same report once: an item that holds its event already is left as it is.
            if store.get(&id).is_some_and(|item| {
                item.evidence.iter().any(|e| e.report == report)
                    || item.events.iter().any(|event| {
                        event.kind == "worker" && event.report.as_deref() == Some(report)
                    })
            }) {
                return Ok(());
            }
            let updated = store.change(&id, |item| {
                let start = item.evidence.len();
                record_evidence(item, report, kind, text, checks, &runs);
                let current = item.specification() == bindings[&id].1;
                if !current {
                    for row in &mut item.evidence[start..] {
                        row.status = EvidenceStatus::Stale;
                    }
                }
                if kind == "review" {
                    // A review says nothing about whether the holder's own dispatch finished.
                    item.version += 1;
                } else {
                    record_worker_event(item, &link, kind, text, report, checked, now);
                    keep_tokens(item, caller, tokens);
                    if item.can_recover(now)
                        && item.work.as_ref().is_some_and(|work| !work.review)
                        && current
                    {
                        match kind {
                            "done" => match parse_worker_result(Some(text)) {
                                Some(WorkerResult::Problem { reason }) => item.settle_worker(
                                    now,
                                    Some(if reason.is_empty() {
                                        "Worker reported a problem."
                                    } else {
                                        &reason
                                    }),
                                ),
                                _ => item.settle_worker(now, None),
                            },
                            "blocked" if !caller.busy => item
                                .settle_worker(now, Some(&super::super::js::one_line(text, 600))),
                            _ => {}
                        }
                        refresh |= item.bot_status() != "working";
                    }
                }
            })?;
            changed |= updated.is_some();
            Ok(())
        });
        drop(store);
        if changed {
            self.publish_items(refresh, false);
        }
        result.map_err(|error: std::io::Error| {
            Fail::other(format!(
                "Report accepted, but its item activity was not saved: {error}"
            ))
        })
    }

    /// Only the current assignee holds the item. Stopping a linked reviewer must leave it alone.
    pub(super) fn worker_assignment(&self, bot: &str, tab: &ControlTab) -> Option<(String, u64)> {
        self.items().bot_open(bot).find_map(|item| {
            let work = item.work.as_ref()?;
            (work.authorized() && matches_work(tab, work))
                .then(|| (item.id.clone(), work.generation))
        })
    }

    /// The owner's change to one item (`id`) or several (`ids`), `BotsRequest` `item`: mailed once to each item's
    /// chat, an answer as a turn. Answers `question_changed` when an answer names a question the bot replaced.
    pub(super) async fn owner_item(&self, request: &Value, archived: bool) -> R<Value> {
        self.owner_item_for(request, archived, None).await
    }

    pub(super) async fn owner_item_for(
        &self,
        request: &Value,
        archived: bool,
        stopped_generation: Option<u64>,
    ) -> R<Value> {
        let mut corrections = Vec::new();
        let (refused, sessions, finished) = self
            .commit_owner_item(request, archived, stopped_generation, &mut corrections)
            .await?;
        // Attribute only after the owner transaction commits and releases the item lock.
        for (path, id) in corrections {
            let state = self.host.state();
            if let Some(tab) = state.tabs.iter().find(|t| {
                t.device.is_none() && !t.viewing && t.session_path.as_deref() == Some(&path)
            }) {
                self.skill_evidence(tab, id, false).await;
            }
        }
        for session in &sessions {
            self.deliver_item_mail(session).await;
        }
        self.after_items_closed(&finished).await;
        let mut outcome = json!({});
        if let Some(code) = refused {
            outcome["refused"] = json!(code);
        }
        if request["action"] == "itemBatch" {
            let key = request["requestId"].as_str().expect("validated item batch");
            let Some(result) = self.items().batch_result(key).map_err(item_store_error)? else {
                return fail("Could not read the committed item batch receipt.");
            };
            outcome["itemBatchResult"] = result;
        }
        Ok(outcome)
    }

    async fn commit_owner_item(
        &self,
        request: &Value,
        archived: bool,
        stopped_generation: Option<u64>,
        corrections: &mut Vec<(String, String)>,
    ) -> R<(Option<&'static str>, Vec<String>, Vec<String>)> {
        let ids: Vec<&str> = match request.get("ids").and_then(Value::as_array) {
            Some(ids) => ids.iter().filter_map(Value::as_str).collect(),
            None => request
                .get("id")
                .and_then(Value::as_str)
                .into_iter()
                .collect(),
        };
        let now = self.now();
        let at = iso(now.max(0.0) as u64);
        let text_of = |key: &str, max: usize| {
            request
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(|text| cut(text, max))
        };
        let comment = text_of("comment", TEXT_MAX);
        let note = text_of("note", TEXT_MAX);
        let wait = text_of("wait", WAIT_MAX);
        let request_id = item_request_key(request);
        let asked_status = request
            .get("status")
            .and_then(Value::as_str)
            .filter(|status| STATUSES.contains(status))
            .map(str::to_owned)
            .or_else(|| wait.as_ref().map(|_| "waiting".to_owned()));
        let snooze: Option<Option<String>> = match request.get("snoozeUntil") {
            Some(Value::Null) => Some(None),
            Some(Value::String(until)) if parse_iso(until).is_some() => Some(Some(until.clone())),
            _ => None,
        };
        let named = request
            .get("answer")
            .and_then(|answer| answer.get("question"))
            .and_then(Value::as_u64);
        // A refused or replayed batch must never contact a worker named in the request.
        // Check again under the commit lock after any live reads.
        let read_totals = if asked_status.as_deref().is_some_and(|s| !is_open(s)) {
            let store = self.items();
            if archived && ids.iter().any(|id| store.get(id).is_none()) {
                return fail("No such item on this computer.");
            }
            match request_id.as_deref() {
                Some(key) => store.batch_result(key).map_err(item_store_error)?.is_none(),
                None => true,
            }
        } else {
            false
        };
        let totals = if read_totals {
            self.closing_tokens(&ids).await
        } else {
            Vec::new()
        };
        // Match delete's lock order. No waits for workers or mail while holding this guard.
        let _lifecycle = self.bot_moves.read().await;
        let mut store = self.items();
        if archived && ids.iter().any(|id| store.get(id).is_none()) {
            return fail("No such item on this computer.");
        }
        if let Some(key) = request_id.as_deref()
            && let Some(receipt) = store.batch_result(key).map_err(item_store_error)?
        {
            if archived {
                let same_ids = receipt["ids"].as_array().is_some_and(|saved| {
                    saved
                        .iter()
                        .map(Value::as_str)
                        .eq(ids.iter().copied().map(Some))
                });
                if !same_ids {
                    return fail("That request id belongs to another item change.");
                }
                if let Some(q) = named {
                    for id in &ids {
                        let item = store.get(id).expect("checked item id");
                        let id = json!(id);
                        let outcome = |question| {
                            store
                                .item_receipt(&item.bot, &id, key, question)
                                .map_err(item_store_error)
                        };
                        if outcome(Some(q))?["outcome"] == "unknown"
                            && matches!(
                                outcome(None)?["outcome"].as_str(),
                                Some("answered" | QUESTION_CHANGED)
                            )
                        {
                            return fail("That request did not answer this question.");
                        }
                    }
                }
            }
            let refused = match receipt["refused"].as_str() {
                None => None,
                Some(QUESTION_CHANGED) => Some(QUESTION_CHANGED),
                Some(code) => return fail(format!("Unknown stored item refusal: {code}")),
            };
            // Only the original commit's changed rows, never the retry's supplied targets.
            let mut seen = HashSet::new();
            let sessions = receipt["changed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| store.get(row["id"].as_str()?))
                .map(|item| item.session.as_str())
                .filter(|session| seen.insert(*session))
                .map(str::to_owned)
                .collect();
            return Ok((refused, sessions, Vec::new()));
        }
        let mut mails: Vec<(String, Mail)> = Vec::new();
        let mut groups: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut skill_hints = HashMap::new();
        let mut seen = HashSet::new();
        let mut changed = Vec::new();
        let mut context = false;
        let mut closed = Vec::new();
        let mut finished: Vec<String> = Vec::new();
        let mut refused = None;
        let mut refused_items = Vec::new();
        for &id in &ids {
            if !seen.insert(id) {
                continue;
            }
            let Some(found) = store
                .get(id)
                .filter(|item| archived || item.visible_at(now))
            else {
                continue;
            };
            // The abort reply can arrive after completion or reassignment. Check under the commit lock.
            if let Some(generation) = stopped_generation
                && (!found.is_open()
                    || !found
                        .work
                        .as_ref()
                        .is_some_and(|work| work.authorized() && work.generation == generation))
            {
                continue;
            }
            if let Some(key) = request_id.as_deref()
                && store.has_request(id, key).map_err(item_store_error)?
            {
                continue;
            }
            if named.is_some() && found.question.as_ref().map(|question| question.id) != named {
                refused = Some(QUESTION_CHANGED);
                refused_items.push((id, named));
                continue;
            }
            if request.get("answer").is_some()
                && found.question.is_none()
                && found
                    .events
                    .iter()
                    .rev()
                    .find(|event| {
                        matches!(
                            event.kind.as_str(),
                            "asked" | "answered" | "withdrawn" | "self_decided"
                        )
                    })
                    .is_some_and(|event| {
                        matches!(event.kind.as_str(), "withdrawn" | "self_decided")
                    })
            {
                refused = Some(QUESTION_CHANGED);
                refused_items.push((id, named));
                continue;
            }
            let answer: Option<String> = request.get("answer").and_then(|answer| {
                let picked = answer
                    .get("choice")
                    .and_then(Value::as_u64)
                    .and_then(|choice| {
                        found
                            .question
                            .as_ref()?
                            .options
                            .get(choice as usize)
                            .cloned()
                    });
                let written = answer
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| cut(text, TEXT_MAX));
                match (picked, written) {
                    (Some(picked), Some(written)) => Some(format!("{picked} — {written}")),
                    (picked, written) => picked.or(written),
                }
            });
            let (answer, comment) = match (answer, &found.question) {
                (Some(answer), Some(_)) => (Some(answer), comment.clone()),
                // Nothing waits on an answer any more: the words stay as a comment.
                (Some(answer), None) => (
                    None,
                    Some(match &comment {
                        Some(comment) => format!("{answer}\n\n{comment}"),
                        None => answer,
                    }),
                ),
                (None, _) => (None, comment.clone()),
            };
            // Waiting again on a Waiting item edits what it waits on.
            let status = asked_status.clone().filter(|status| {
                *status != found.status || (status == "waiting" && wait.is_some())
            });
            let snooze = snooze
                .clone()
                .filter(|snooze| *snooze != found.snoozed_until);
            // An empty change: no version, no event, no mail.
            if status.is_none() && answer.is_none() && comment.is_none() && snooze.is_none() {
                continue;
            }
            let item = {
                // Commit the authoritative row, including its worker generation and pending mail.
                let mut item = found.clone();
                let before = found.bot_status();
                if let Some(answer) = &answer {
                    let question = item.question.as_ref().map(|question| question.id);
                    let event = item.event(&at, "owner", "answered", Some(answer));
                    event.question = question;
                    event.request = request_id.clone();
                    item.question = None;
                    if status.is_none() && item.status == "needs_you" {
                        item.status = "working".to_owned();
                    }
                }
                if let Some(status) = &status {
                    if status == "waiting"
                        && let Some(wait) = &wait
                    {
                        item.wait = Some(ItemWait {
                            text: wait.clone(),
                            until: None,
                            at: Some(at.clone()),
                        });
                        if before == "waiting" {
                            let event = item.event(&at, "owner", "status", Some("waiting"));
                            event.from = Some(before.to_owned());
                            event.note = Some(wait.clone());
                        }
                    }
                    item.status = status.clone();
                }
                if let Some(comment) = &comment {
                    item.event(&at, "owner", "commented", Some(comment)).request =
                        request_id.clone();
                }
                if let Some(snooze) = &snooze {
                    let early = item.snoozed(now);
                    item.snoozed_until = snooze.clone();
                    match snooze {
                        Some(until) => {
                            item.event(&at, "owner", "snoozed", Some(until));
                        }
                        None if early => {
                            item.event(&at, "owner", "unsnoozed", None);
                        }
                        None => {}
                    }
                }
                let why = if item.status == "waiting" {
                    wait.as_deref()
                } else {
                    note.as_deref()
                };
                for (tab, tokens) in &totals {
                    keep_tokens(&mut item, tab, *tokens);
                }
                let shared = item.status == "canceled" && store.other_worker_user(&item, &finished);
                settle_status(&mut item, before, &at, now, "owner", why, shared);
                item.version += 1;
                item.updated_at = at.clone();
                item.touched = now;
                if !item.is_open() && item.close_note.is_none() {
                    item.close_note = note.clone().or_else(|| comment.clone());
                }
                item
            };
            context |= context_changed(found, &item, now);
            if !item.is_open() && item.status != found.status {
                finished.push(item.id.clone());
            }
            if !item.is_open() && found.is_open() {
                closed.push((item.bot.clone(), closing_line(&item, &at)));
            }
            let mut lines: Vec<String> = Vec::new();
            if let Some(answer) = &answer {
                lines.push(format!("The owner answered: {answer}"));
            }
            if let Some(status) = &status {
                lines.push(match (status.as_str(), wait.as_deref(), note.as_deref()) {
                    ("waiting", Some(wait), _) => {
                        format!("The owner set it to waiting on: {wait}.")
                    }
                    (_, _, Some(note)) => format!("The owner set it to {status}: {note}"),
                    _ => format!("The owner set it to {status}."),
                });
            }
            if let Some(comment) = &comment {
                lines.push(format!("The owner commented: {comment}"));
            }
            // A snooze alone mails nobody: the item keeps its status (Orca's `BotItemSnooze.tsx`).
            if lines.is_empty() {
                changed.push(item);
                continue;
            }
            let line = format!(
                "Item #{} “{}” [{}]: {}",
                item.number,
                item.title,
                item.status,
                lines.join(" ")
            );
            let (index, count) = groups.entry(&found.session).or_insert_with(|| {
                let id = format!("item-{}-v{}", item.id, item.version);
                let mail = Mail::new(&id, "momo", "the owner", "", MailKind::Note, "", now);
                let index = mails.len();
                mails.push((item.session.clone(), mail));
                (index, 0)
            });
            if item
                .events
                .iter()
                .rev()
                .take_while(|event| event.id == 0)
                .any(episode::correction)
            {
                let target = match &found.work {
                    None => Some(&found.session),
                    Some(work) if work.device.is_none() => work.session.as_ref(),
                    _ => None,
                };
                if let Some(path) = target {
                    corrections.push((path.clone(), format!("owner:{}:{}", item.id, item.version)));
                }
            }
            if let std::collections::hash_map::Entry::Vacant(slot) = skill_hints.entry(*index)
                && let Some(hint) = episode::proposal(&item, &store, now, true)
            {
                slot.insert(hint);
            }
            let mail = &mut mails[*index].1;
            if *count == 0 {
                mail.text = line;
            } else {
                mail.text.push('\n');
                mail.text.push_str(&line);
            }
            // One UTF-16 unit needs at most three UTF-8 bytes. Bound the plan before rendering the envelope.
            if mail.text.len() > 3 * MAIL_UNITS_MAX {
                return fail(MAIL_TOO_LONG);
            }
            *count += 1;
            if answer.is_some() {
                mail.kind = MailKind::Question;
                mail.instruction.get_or_insert_with(|| {
                    "The owner answered your item's question: go on with the item now.".to_owned()
                });
            }
            changed.push(item);
        }
        for (index, count) in groups.into_values().filter(|(_, count)| *count > 1) {
            mails[index].1.id.push_str(&format!("+{count}"));
        }
        // At most one suggestion per chat. An optional hint cannot make a valid owner edit fail.
        for (index, hint) in skill_hints {
            let mail = &mut mails[index].1;
            // Keep engine advice outside the owner's words in the mail envelope.
            let original = mail.instruction.take();
            mail.instruction = Some(match &original {
                Some(instruction) => format!("{instruction}\n{hint}"),
                None => hint,
            });
            if mail_text(mail).encode_utf16().nth(MAIL_UNITS_MAX).is_some() {
                mail.instruction = original;
            }
        }
        if mails
            .iter()
            .any(|(_, mail)| mail_text(mail).encode_utf16().nth(MAIL_UNITS_MAX).is_some())
        {
            return fail(MAIL_TOO_LONG);
        }
        let revoked: Vec<_> = changed
            .iter()
            .filter(|item| item.work.as_ref().is_some_and(|w| w.revoked && !w.released))
            .map(|item| item.id.clone())
            .collect();
        let changed_any = !changed.is_empty();
        if changed_any || request_id.is_some() {
            store
                .commit_owner_scoped(
                    changed,
                    request_id.as_deref(),
                    refused,
                    &mails,
                    &ids,
                    &refused_items,
                )
                .map_err(item_store_error)?;
        }
        drop(store);
        for id in &revoked {
            if let Some(item) = self.items().get(id) {
                self.stop_revoked_worker(item);
            }
        }
        for (id, line) in closed {
            self.journal_line(&id, &line, &at);
        }
        if changed_any {
            self.items_changed(context);
        }
        Ok((
            refused,
            mails.into_iter().map(|(session, _)| session).collect(),
            finished,
        ))
    }

    /// `momo_session_open {item}` from a bot's chat: each child it opened is linked to the item, and a planned
    /// item is now being worked on. False when the item closed meanwhile: a closed item takes no new session.
    pub fn link_opened(&self, caller: &ControlTab, key: &str, child_tab: &str) -> R<bool> {
        let state = self.host.state();
        let Some(bot) = self.bot_of_folder(&caller.cwd) else {
            return fail("item works only from a bot's chat.");
        };
        let now = self.now();
        let mut store = self.items();
        let Some((id, open)) = store
            .find(&bot.id, key)
            .map_err(item_store_error)?
            .filter(|item| item.visible_at(now))
            .map(|found| (found.id.clone(), found.is_open()))
        else {
            return fail(format!("No item \"{key}\" of the bot {}.", bot.name));
        };
        if !open {
            return Ok(false);
        }
        let tab = session_tab(&state, child_tab);
        check_session_link(&store, &id, child_tab, tab)?;
        let at = iso(now.max(0.0) as u64);
        let changed = store.change(&id, |item| {
            let before = item.bot_status().to_owned();
            if !item
                .links
                .iter()
                .any(|link| link.kind == "session" && link.target == child_tab)
            {
                item.links.push(ItemLink {
                    kind: "session".to_owned(),
                    target: child_tab.to_owned(),
                    device: tab.and_then(|tab| tab.device.clone()),
                    meter: Some(ItemMeter {
                        start: now as u64,
                        baseline: Some(0),
                    }),
                    ..ItemLink::default()
                });
            }
            item.event(&at, "bot", "linked", Some(child_tab));
            if item.status == "planned" || item.awaiting_replacement(child_tab) {
                item.status = "working".to_owned();
            }
            settle_status(item, &before, &at, now, "bot", None, false);
            item.version += 1;
            item.updated_at = at.clone();
            item.touched = now;
        });
        changed.map_err(item_store_error)?;
        drop(store);
        self.items_changed(true);
        Ok(true)
    }
}

/// After a change: a status change is recorded with what it left and why, a closed item records when it closed, a
/// reopened one forgets it, an item that no longer asks drops its question (and one no longer waiting its wait), and
/// a close or a new question ends a snooze early.
fn settle_status(
    item: &mut ItemRecord,
    before: &str,
    at: &str,
    now: f64,
    actor: &str,
    note: Option<&str>,
    shared: bool,
) {
    if item.status == "canceled"
        && let Some(work) = item.work.as_mut()
        && work.authorized()
    {
        // Revocation stops the entire worker. Release just this receipt if
        // another open item still needs the session.
        work.revoked = !shared;
        // A paired host can already have a receipt before local acceptance.
        if shared
            || work.device.is_none()
                && work.accepted_tab.is_none()
                && work.session.is_none()
                && work.process_tag.is_none()
        {
            work.released = true;
            item.origin.clone_from(&work.origin);
        }
    }
    if item.status != "working" {
        item.stage = None;
    }
    if item.bot_status() != before {
        let to = item.bot_status().to_owned();
        let event = item.event(at, actor, "status", Some(&to));
        event.from = Some(before.to_owned());
        event.note = note.map(str::to_owned);
    }
    if item.is_open() {
        item.closed = None;
        item.closed_at = None;
    } else if item.closed.is_none() {
        item.closed = Some(now);
        item.closed_at = Some(at.to_owned());
    }
    if item.status != "needs_you" {
        item.question = None;
    }
    if item.status != "waiting" {
        item.wait = None;
    }
    let ends_snooze = !item.is_open() || (item.status == "needs_you" && before != "needs_you");
    if ends_snooze
        && let Some(until) = item.snoozed_until.take()
        && parse_iso(&until).is_some_and(|until| until > now)
    {
        item.event(at, actor, "unsnoozed", None).early = true;
    }
}

/// A linked session's state as its tab shows it now.
pub(super) fn session_state(tab: &ControlTab) -> &'static str {
    if let Some(startup) = tab.worker_startup() {
        return if startup == "queued" {
            "waiting"
        } else {
            "working"
        };
    }
    if tab.busy || tab.resuming {
        return "working";
    }
    if !tab.asks.is_empty() {
        return "waiting";
    }
    match tab.status {
        TabStatus::Exited | TabStatus::Error => "failed",
        _ => match tab.last_run.as_ref().map(|run| run.stop_reason.as_str()) {
            Some("error") => "failed",
            Some("aborted") => "stopped",
            _ => "done",
        },
    }
}
