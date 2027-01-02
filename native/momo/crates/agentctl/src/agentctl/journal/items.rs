//! A bot's items. SQLite keeps the full history. The cache keeps each current row in insertion
//! order with its last 50 events; closing an item only affects visibility, not its retention.
//!
//! Every event has an id, counted across all items (Orca's `e<n>`, `bot-items.ts`): an item's question names the
//! event that asked it, an answer the question it answers, and a bot's Items tab is seen up to an id. The store
//! stamps a new event (id 0) as it saves the change that made it.
//!
//! What an item does not hold is read when the state is listed (`service/work/items.rs`): `stale`, `limitUntil` and
//! each linked session's `state`.

use super::rooms::GroupOrigin;
use crate::relock::RelockRw;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

mod mail;
pub use mail::{ItemMail, ItemMailState};
mod memory;
pub use memory::{MemoryAuthor, MemoryChange, MemoryRow};
mod queries;
pub use queries::Holders;
mod questions;
pub use questions::{
    HISTORY_APPROVALS, HISTORY_PAGE, HISTORY_ROWS, HistoryCursor, QuestionEntry, names_secret,
    picked_only,
};
mod storage;
pub(crate) mod transfer;
pub use transfer::ownership;

/// `ITEM_STATUSES`.
pub const STATUSES: [&str; 6] = [
    "planned",
    "working",
    "waiting",
    "needs_you",
    "done",
    "canceled",
];

/// Bot-selected display stage. Keep the lifecycle and paired board status as `working`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemStage {
    Review,
    Merge,
}

/// `ITEM_OPEN_STATUSES`.
pub const OPEN_STATUSES: [&str; 4] = ["planned", "working", "waiting", "needs_you"];
/// How long a closed item appears in v1.
pub const CLOSED_KEPT_MS: f64 = 7.0 * 24.0 * 60.0 * 60_000.0;
/// Newest events shown in v1.
pub const EVENTS_KEPT: usize = 50;

pub fn is_open(status: &str) -> bool {
    OPEN_STATUSES.contains(&status)
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// A picture shown with a question: its file's name, and the copy this computer keeps of it
/// (`workspace::IMAGE_REFERENCE`), so the question still shows it once the file is gone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemImage {
    pub name: String,
    pub url: String,
}

/// One question of several asked at once (Orca's `BotItemDecision`): its quick replies, the one recommended, and
/// whether several may be picked.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDecision {
    pub question: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub multi: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ItemImage>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemQuestion {
    pub text: String,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended: Option<u32>,
    /// The event that asked it; an answer naming another question is refused.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub id: u64,
    /// Several questions asked at once (at most `DECISIONS_MAX`); `text` is then the words around them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<ItemDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ItemImage>,
}

/// Questions one ask may hold (Orca's `BOT_ITEM_ASK_LIMITS.questions`).
pub const DECISIONS_MAX: usize = 5;
/// Pictures one question may show.
pub const IMAGES_MAX: usize = 6;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemWait {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    /// When it was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// Session counters at the binding boundary. Private to the host journal.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ItemMeter {
    pub start: u64,
    pub baseline: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemLink {
    /// `session`, `pr`, `url`, `file` or `schedule`.
    pub kind: String,
    #[serde(rename = "ref")]
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meter: Option<ItemMeter>,
    /// Committed item usage, captured with a worker report or the item's close.
    #[serde(
        default,
        rename = "totalTokens",
        skip_serializing_if = "Option::is_none"
    )]
    pub total_tokens: Option<u64>,
    /// Read-time: a linked session's state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ItemEvent {
    /// Counted across all items; 0 until the store saved it.
    #[serde(default)]
    pub id: u64,
    pub at: String,
    /// `bot` or `owner`.
    pub actor: String,
    /// `made`, `edited`, `status`, `commented`, `asked`, `answered`, `withdrawn`, `self_decided`, `linked`, `snoozed`, `unsnoozed` or `worker`.
    pub kind: String,
    /// A comment's, an ask's or an answer's words; a status's new status; a link's ref; a snooze's time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// `status`: the status it left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// `status`: why (what a Waiting item waits on, a close note).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// `edited`: the field (`title`, `description`, `doneMeans`) and its words before and after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// An owner comment's request id: the same request again changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// `worker`: the report's id (its mail id), so the same report counts once however often it is resent or
    /// whatever the receiver remembers of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    /// The original ask for an owner answer, withdrawal, or bot decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<u64>,
    /// `unsnoozed`: ended before its time by a question or a close, not by the owner.
    #[serde(default, skip_serializing_if = "is_false")]
    pub early: bool,
    /// `worker`: the linked session and how it ended (`done`, `blocked`); `text` is its report's first line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenRequest {
    pub id: String,
    pub fingerprint: String,
}

/// A revoked conversation remains revoked when a later generation takes the item.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RevokedWorker {
    device: Option<String>,
    tab: Option<String>,
    session: Option<String>,
}

impl RevokedWorker {
    fn matches(&self, device: Option<&str>, tab: &str, session: Option<&str>) -> bool {
        self.device.as_deref() == device
            && match (self.session.as_deref(), session) {
                (Some(old), Some(current)) => old == current,
                _ => self.tab.as_deref() == Some(tab),
            }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemWork {
    pub generation: u64,
    pub requested_by: String,
    /// Bound when this generation is reserved, before the worker or its tab exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GroupOrigin>,
    /// A review can itself hold an unassigned item. Keep its role across restarts.
    #[serde(default, skip_serializing_if = "is_false")]
    pub review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default)]
    pub released: bool,
    /// Revocation survives reopening the item. Only confirmed teardown releases the generation.
    #[serde(default, skip_serializing_if = "is_false")]
    pub revoked: bool,
    /// A failed paired open is awaiting host rollback. Ordinary cancellation also
    /// revokes the worker, but can never discard an already submitted prompt.
    #[serde(default, skip_serializing_if = "is_false")]
    pub rollback_pending: bool,
    /// The host-issued process tag observed on the bound local worker, never a tool argument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_tag: Option<String>,
    /// A late request from an older generation cannot start a new one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub revoked_workers: Vec<RevokedWorker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<OpenRequest>,
    pub effect_key: String,
    /// Receipt for the open effect, not the holder address. Written before main creates a worktree or tab.
    pub accepted_tab: Option<String>,
    /// None while the reserved open has not bound its new saved session.
    pub session: Option<String>,
}

impl ItemWork {
    pub fn revoked_workers_for_successor(&self) -> Vec<RevokedWorker> {
        let mut workers = self.revoked_workers.clone();
        if self.revoked && (self.accepted_tab.is_some() || self.session.is_some()) {
            workers.push(RevokedWorker {
                device: self.device.clone(),
                tab: self.accepted_tab.clone(),
                session: self.session.clone(),
            });
        }
        workers
    }

    /// Every tab and session of this computer the item bound, also those it later withdrew.
    pub fn local_sessions(&self) -> impl Iterator<Item = &String> {
        let own = [&self.accepted_tab, &self.session];
        let own = own.into_iter().filter(|_| self.device.is_none());
        let earlier = self.revoked_workers.iter().filter(|w| w.device.is_none());
        own.chain(earlier.flat_map(|w| [&w.tab, &w.session]))
            .flatten()
    }

    pub fn authorized(&self) -> bool {
        !self.released && !self.revoked && !self.rollback_pending
    }

    /// Whether `name` is its worker's session or tab, on its computer (`device`).
    pub fn names(&self, name: &str) -> bool {
        [&self.session, &self.accepted_tab]
            .into_iter()
            .flatten()
            .any(|held| held == name)
    }

    pub fn receipt(&self, item: &str) -> String {
        self.receipt_open_as(item, None)
    }

    /// `receipt`, naming the open tab that holds the worker (`open as <tab>`): its saved id alone made a bot reopen a
    /// session already open ("That session is already open as …").
    pub fn receipt_open_as(&self, item: &str, tab: Option<&str>) -> String {
        if self.released {
            return format!("Item {item} generation {} has no holder.", self.generation);
        }
        if self.revoked {
            return format!(
                "Item {item} generation {} is revoked; waiting for worker termination.",
                self.generation
            );
        }
        let host = self.device.as_deref().unwrap_or("this computer");
        let open = tab.map_or_else(String::new, |tab| format!(" (open as {tab})"));
        match &self.session {
            Some(path) => format!(
                "Item {item} generation {} held on {host}: {path}{open}.",
                self.generation
            ),
            None => format!(
                "Item {item} generation {} reserved by {} on {host}{open}.",
                self.generation, self.requested_by
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceSource {
    Worker,
    Review,
    Check,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceStatus {
    Passed,
    Failed,
    Unknown,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemEvidence {
    pub report: String,
    pub source: EvidenceSource,
    pub command: String,
    pub status: EvidenceStatus,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ItemRecord {
    pub id: String,
    /// The bot's id.
    pub bot: String,
    /// Per bot, from 1.
    pub number: u32,
    /// The bot chat it belongs to: the owner's changes are mailed there.
    pub session: String,
    /// Origin for unassigned work, including work resumed after a worker release.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<GroupOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<ItemWork>,
    /// Acceptance records stay on the authority, never in a shared board snapshot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mail: BTreeMap<String, ItemMail>,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_means: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<ItemEvidence>,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<ItemStage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<ItemQuestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<ItemWait>,
    #[serde(default)]
    pub links: Vec<ItemLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until: Option<String>,
    /// The item of the same bot that must be done before this one's worker starts (its id; Orca's task `deps`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    /// Epoch ms of `updated_at`, what staleness is measured from.
    #[serde(default)]
    pub touched: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<String>,
    /// Epoch ms it closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_note: Option<String>,
    #[serde(default)]
    pub events: Vec<ItemEvent>,
    #[serde(default)]
    pub version: u32,
    /// Read-time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale: Option<bool>,
    /// Read-time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_until: Option<String>,
}

impl ItemRecord {
    /// A Home assignment supersedes even a group-created item. An aborted reservation
    /// restores the previous origin together with its generation in `undo_work`.
    pub fn group_origin(&self) -> Option<&GroupOrigin> {
        match &self.work {
            Some(work) if !work.released => work.origin.as_ref(),
            _ => self.origin.as_ref(),
        }
    }

    pub fn bot_status(&self) -> &str {
        match self.stage {
            Some(ItemStage::Review) => "review",
            Some(ItemStage::Merge) => "merge",
            None => &self.status,
        }
    }

    pub fn evidence_generation(&self) -> u64 {
        self.work.as_ref().map_or(0, |w| w.generation)
    }

    // Reports without a native run attest to the item specification, not a runner's environment.
    pub fn specification(&self) -> String {
        crate::sha256_hex(
            &serde_json::to_vec(&(&self.id, &self.title, &self.description, &self.done_means))
                .expect("item strings"),
        )
    }

    pub fn refresh_checks(rows: &mut [ItemEvidence]) {
        let receipts = std::cell::LazyCell::new(momo_checks::check::Receipts::read);
        for e in rows {
            if let Some(id) = &e.run
                && e.status != EvidenceStatus::Stale
            {
                let Some(digest) = e.fingerprint.as_deref() else {
                    // An unfinished check may have no digest, but a pass requires one.
                    if e.status == EvidenceStatus::Passed {
                        e.status = EvidenceStatus::Stale;
                    }
                    continue;
                };
                if !receipts.files_match(id, Some(digest)) {
                    e.status = EvidenceStatus::Stale;
                } else if e.passed == Some(true) {
                    e.status = EvidenceStatus::Passed;
                }
            }
        }
    }

    pub fn expire_evidence(&mut self) {
        if self.evidence.is_empty() {
            return;
        }
        let generation = self.evidence_generation();
        let spec = self.specification();
        for e in &mut self.evidence {
            if generation != e.generation
                || self.done_means != e.done_means
                || (e.run.is_none() && e.fingerprint.as_ref() != Some(&spec))
            {
                e.status = EvidenceStatus::Stale;
            }
        }
    }

    pub fn is_open(&self) -> bool {
        is_open(&self.status)
    }

    /// The newest event by which the owner answered a question, and by which the bot closed one itself; 0 for none.
    pub fn questions_closed(&self) -> (u64, u64) {
        let newest = |kinds: &[&str]| {
            let events = self.events.iter();
            let closed = events.filter(|event| kinds.contains(&event.kind.as_str()));
            closed.map(|event| event.id).max().unwrap_or(0)
        };
        (
            newest(&["answered"]),
            newest(&["withdrawn", "self_decided"]),
        )
    }

    /// Whether it is snoozed at `now` (epoch ms).
    pub fn snoozed(&self, now: f64) -> bool {
        self.is_open()
            && self
                .snoozed_until
                .as_deref()
                .and_then(parse_iso)
                .is_some_and(|until| until > now)
    }

    pub fn visible_at(&self, now: f64) -> bool {
        self.closed
            .is_none_or(|closed| now - closed < CLOSED_KEPT_MS)
    }

    /// Clone only the v1 window, not an unbounded history that its reader would discard.
    /// Shared board snapshots also omit authority-only `work` and `mail`.
    pub fn v1(&self) -> Self {
        Self {
            id: self.id.clone(),
            bot: self.bot.clone(),
            number: self.number,
            session: self.session.clone(),
            origin: None,
            work: None,
            mail: BTreeMap::new(),
            title: self.title.clone(),
            description: self.description.clone(),
            done_means: self.done_means.clone(),
            // Legacy summaries do not walk worktrees. Only a refreshed detail can attest to a native pass.
            evidence: self
                .evidence
                .iter()
                .cloned()
                .map(|mut row| {
                    if row.run.is_some() && row.status == EvidenceStatus::Passed {
                        row.status = EvidenceStatus::Unknown;
                    }
                    row
                })
                .collect(),
            status: self.status.clone(),
            stage: self.stage,
            question: self.question.clone(),
            wait: self.wait.clone(),
            links: self
                .links
                .iter()
                .cloned()
                .map(|mut link| {
                    link.meter = None;
                    link.device = None;
                    link
                })
                .collect(),
            snoozed_until: self.snoozed_until.clone(),
            after: self.after.clone(),
            created_at: self.created_at.clone(),
            updated_at: self.updated_at.clone(),
            touched: self.touched,
            closed_at: self.closed_at.clone(),
            closed: self.closed,
            close_note: self.close_note.clone(),
            events: self.events[self.events.len().saturating_sub(EVENTS_KEPT)..].to_vec(),
            version: self.version,
            stale: self.stale,
            limit_until: self.limit_until.clone(),
        }
    }

    /// Records one event (newest last); the caller may fill its other fields.
    pub fn event(
        &mut self,
        at: &str,
        actor: &str,
        kind: &str,
        text: Option<&str>,
    ) -> &mut ItemEvent {
        self.events.push(ItemEvent {
            at: at.to_owned(),
            actor: actor.to_owned(),
            kind: kind.to_owned(),
            text: text.map(str::to_owned),
            ..ItemEvent::default()
        });
        self.events.last_mut().expect("an event was just pushed")
    }
}

// Older readers skip this non-item row. If an older writer drops it, number-only writes fail closed.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BoardNumbers {
    pub(super) last_issued: BTreeMap<String, u32>,
}

struct MarkerLock(File);

impl Drop for MarkerLock {
    fn drop(&mut self) {
        // A child between fork and exec still has the same open file description.
        // Closing our descriptor alone would leave its flock held until the child execs.
        let _ = self.0.unlock();
    }
}

/// A control connection can retain this view without retaining the SQLite
/// connection or its writer lock. Each store has its own committed view.
#[derive(Clone, Default)]
pub(crate) struct Revocations(Arc<RwLock<RevokedWorkers>>);

#[derive(Default)]
struct RevokedWorkers {
    stopping: HashSet<String>,
    bindings: Vec<RevokedWorker>,
}

impl Revocations {
    pub(crate) fn extend_stopping(&self, tags: &mut HashSet<String>) {
        tags.extend(self.0.reread().stopping.iter().cloned());
    }

    pub(crate) fn contains(&self, device: Option<&str>, tab: &str, session: Option<&str>) -> bool {
        self.0
            .reread()
            .bindings
            .iter()
            .any(|w| w.matches(device, tab, session))
    }
}

/// The items.
pub struct Items {
    pub(crate) revocations: Revocations,
    db: rusqlite::Connection,
    // Fields drop in order. Keep the writer lock through SQLite connection close.
    _writer: Option<MarkerLock>,
    file: Option<PathBuf>,
    moves: ownership::Moves,
    numbers: BoardNumbers,
    items: Vec<ItemRecord>,
    by_id: HashMap<String, usize>,
    last_event: u64,
    /// Events through this id were already on disk when the service started.
    pub(crate) restored_through: u64,
    mail_cursor: String,
    unsaved_questions: Vec<QuestionEntry>,
    feed: queries::Feed,
    #[cfg(any(test, feature = "test-support"))]
    full_reads: std::cell::Cell<usize>,
}

/// What tells two bindings of one worker session apart: a local session file's key that a Windows spelling does not
/// change (`canonical_local_path_key`), and any other session (a native id, a paired host's file) as it is.
pub(crate) fn worker_session_key(device: Option<&str>, session: &str) -> String {
    if device.is_none() && session.ends_with(".jsonl") {
        crate::agentctl::service::host::canonical_local_path_key(session)
    } else {
        session.to_owned()
    }
}

pub(crate) fn same_local_worker(a: &str, b: &str) -> bool {
    a == b
        || (a.ends_with(".jsonl")
            && b.ends_with(".jsonl")
            // Do not resolve every unrelated file in a bot's history on each sweep.
            && a.rsplit(['/', '\\']).next() == b.rsplit(['/', '\\']).next()
            && worker_session_key(None, a) == worker_session_key(None, b))
}

/// Whether the catalog's `listed` ref is the journal of the Provider CLI or Direct API conversation `session`, the name
/// an item and the pool have for it.
pub(crate) fn lists_conversation(listed: &str, session: &str) -> bool {
    let Some((name, _)) = listed
        .strip_prefix("momo-journal:")
        .and_then(|rest| rest.split_once(':'))
    else {
        return false;
    };
    crate::sessions::deleted::JOURNAL_BACKENDS
        .iter()
        .filter(|backend| backend.canonical_name() == name)
        .filter_map(|backend| {
            crate::agent::registry::AdapterRegistry::journal_id(*backend, session)
                .map(|id| crate::sessions::journal_ref(*backend, &id))
        })
        .any(|reference| reference == listed)
}

impl Items {
    /// A closed port can still be referenced by a running request or timer. Close
    /// SQLite before releasing its marker and reject writes from those stale owners.
    pub(crate) fn retire(&mut self) -> std::io::Result<()> {
        if self._writer.is_some() {
            let empty = Self::new(None)?;
            empty
                .db
                .execute_batch("PRAGMA query_only=ON")
                .map_err(storage::sql)?;
            *self = empty;
        }
        Ok(())
    }

    pub fn stored_at(&self, file: &std::path::Path) -> bool {
        self.file.as_deref() == Some(file)
    }

    pub(crate) fn blocks_work(&self, bot: &str, id: &str) -> bool {
        self.bot_open(bot)
            .any(|next| next.after.as_deref() == Some(id))
    }

    /// Include closed rows as their assignments still fence ownership transfers.
    pub(crate) fn held_workers(&self) -> impl Iterator<Item = (&ItemRecord, &ItemWork)> {
        let access = self.access();
        self.items.iter().filter_map(move |item| {
            let work = item.work.as_ref()?;
            (!work.released && !access.blocked(&item.bot)).then_some((item, work))
        })
    }

    pub fn bound_worker(&self, tab: Option<&str>, session: Option<&str>) -> Option<(&str, u64)> {
        self.items.iter().find_map(|item| {
            let work = item.work.as_ref()?;
            if work.released || work.device.is_some() {
                return None;
            }
            let bound = session.is_some_and(|s| work.session.as_deref() == Some(s))
                || tab.is_some_and(|t| work.accepted_tab.as_deref() == Some(t));
            bound.then_some((item.id.as_str(), work.generation))
        })
    }

    /// Build from the updated cache after commit, then swap before the next transaction.
    /// Neither a database write nor a scan of the board holds the readers' lock.
    fn publish_revocations(&self) {
        let next = RevokedWorkers {
            stopping: self.stopping_tags().map(str::to_owned).collect(),
            bindings: self
                .items
                .iter()
                .filter_map(|row| row.work.as_ref())
                .flat_map(ItemWork::revoked_workers_for_successor)
                .collect(),
        };
        let old = std::mem::replace(&mut *self.revocations.0.rewrite(), next);
        drop(old);
    }

    pub fn stopping_tags(&self) -> impl Iterator<Item = &str> {
        self.items
            .iter()
            .filter_map(|row| row.work.as_ref())
            .filter(|w| w.device.is_none() && w.revoked && !w.released)
            .filter_map(|w| w.process_tag.as_deref())
    }

    /// Whether this exact worker binding can retire. Its item can still need follow-up while open,
    /// and cancel must first confirm that the worker and its child processes have exited.
    pub fn worker_item_finished(
        &self,
        device: Option<&str>,
        tab: &str,
        former_ids: &[String],
        session: Option<&str>,
        same_session: impl Fn(&str) -> bool,
        release_working: impl Fn(&ItemWork) -> bool,
    ) -> Option<bool> {
        let mut finished = None;
        for item in &self.items {
            let Some(work) = item.work.as_ref().filter(|w| w.device.as_deref() == device) else {
                continue;
            };
            let tab_matches = work.accepted_tab.as_deref().is_some_and(|accepted| {
                accepted == tab || former_ids.iter().any(|old| old == accepted)
            });
            // A saved conversation survives a new tab id. A provisional id alone cannot
            // identify its successor, so promotion still requires the accepted tab.
            let saved = work.session.as_deref();
            let same = saved.is_some_and(&same_session);
            if !tab_matches && !same {
                continue;
            }
            let provisional = saved.is_none_or(|id| {
                Some(id) == work.accepted_tab.as_deref()
                    || (crate::agent::journal::is_pending_native_id(id)
                        && session.is_some_and(|s| !crate::agent::journal::is_pending_native_id(s)))
            });
            // A delivered finish frees only this exact working session. A pending
            // cancel, a question or a conflicting durable identity always vetoes it.
            let reported = same
                && item.status == "working"
                && item.question.is_none()
                && work.authorized()
                && release_working(work);
            if self.other_worker_user(item, &[])
                || !(same || provisional)
                || !(reported
                    || item.status == "done"
                    || (item.status == "canceled" && work.released))
            {
                return Some(false);
            }
            finished = Some(true);
        }
        finished
    }

    /// Every worker session an item bound (each generation's, revoked or current), with whether that item is over for
    /// it: done, or canceled once its worker was released.
    fn worker_bindings(
        &self,
        bot: Option<&str>,
    ) -> impl Iterator<Item = (Option<String>, String, bool, &ItemRecord)> {
        self.items
            .iter()
            .filter(move |item| bot.is_none_or(|id| id == item.bot))
            .flat_map(|item| {
                let work = item.work.as_ref();
                let finished = work.is_some_and(|work| {
                    item.status == "done" || (item.status == "canceled" && work.released)
                });
                let current = work.map(|work| (work.device.clone(), work.session.clone()));
                let earlier = work
                    .into_iter()
                    .flat_map(|work| &work.revoked_workers)
                    .map(|old| (old.device.clone(), old.session.clone()));
                current
                    .into_iter()
                    .chain(earlier)
                    .filter_map(move |(device, session)| {
                        session
                            .filter(|s| {
                                !s.is_empty() && !crate::agent::journal::is_pending_native_id(s)
                            })
                            .map(|session| (device, session, finished, item))
                    })
            })
    }

    /// Keep earlier generations attributable after retirement removes the bot's live worker link.
    pub fn local_worker_sessions(&self, bot: &str) -> impl Iterator<Item = (String, &ItemRecord)> {
        self.worker_bindings(Some(bot))
            .filter_map(|(device, session, _, item)| device.is_none().then_some((session, item)))
    }

    /// The saved sessions of the workers items bound whose every binding is over. One whose tab closed before its item
    /// did is retired from here (`retire_stored_workers`): the tab path never sees it again. The spellings of one local
    /// session file (a Windows drive's case, `\` or `/`, a `\\?\` prefix) are one session, named as an item first did.
    pub fn finished_worker_sessions(&self) -> Vec<(Option<String>, String)> {
        self.retirement_candidates(std::iter::empty())
    }

    /// Unbound local spawns may retire too, subject to every binding's veto.
    pub(crate) fn retirement_candidates(
        &self,
        spawned: impl Iterator<Item = String>,
    ) -> Vec<(Option<String>, String)> {
        let mut verdict: HashMap<(Option<String>, String), (String, bool)> = HashMap::new();
        for (device, session, finished, _) in self.worker_bindings(None) {
            let key = worker_session_key(device.as_deref(), &session);
            let finished = finished && !self.session_in_use(device.as_deref(), &session);
            verdict.entry((device, key)).or_insert((session, true)).1 &= finished;
        }
        for session in spawned {
            verdict
                .entry((None, worker_session_key(None, &session)))
                .or_insert((session, true));
        }
        verdict
            .into_iter()
            .filter_map(|((device, _), (session, finished))| finished.then_some((device, session)))
            .collect()
    }

    /// Whether `session` on `device` is still one `finished_worker_sessions` lists: an owner can reopen its item while
    /// a retirement awaits the host.
    pub fn worker_session_finished(&self, device: Option<&str>, session: &str) -> bool {
        self.worker_session_status(device, session) == Some(true)
    }

    /// A board event carries the original report id even after the outbox expires.
    pub(crate) fn worker_reported(
        &self,
        session: &str,
        matches: impl Fn(&str, &str, &str) -> bool,
    ) -> bool {
        // The restored tab may name the catalog journal. Verify both the
        // binding and the event against that exact backend's journal, but
        // retain the original wire names for the report id.
        let identifies =
            |id: &str| same_local_worker(id, session) || lists_conversation(session, id);
        for (device, path, finished, item) in self.worker_bindings(None) {
            if !finished || device.is_some() || !identifies(&path) {
                continue;
            }
            let Some(work) = item.work.as_ref() else {
                continue;
            };
            for event in &item.events {
                let (Some(link), Some(id)) = (event.link.as_deref(), event.report.as_deref())
                else {
                    continue;
                };
                // Compare identities by key, but the report id hashed the original wire spelling.
                if event.kind == "worker"
                    && event.state.as_deref() == Some("done")
                    && identifies(link)
                    && [link, &path, session]
                        .iter()
                        .any(|sender| matches(sender, &work.requested_by, id))
                {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) fn worker_session_status(
        &self,
        device: Option<&str>,
        session: &str,
    ) -> Option<bool> {
        let key = worker_session_key(device, session);
        let mut bound = false;
        for (other, saved, finished, _) in self.worker_bindings(None) {
            if other.as_deref() == device && worker_session_key(device, &saved) == key {
                if !finished {
                    return Some(false);
                }
                bound = true;
            }
        }
        bound.then(|| !self.session_in_use(device, session))
    }

    /// The items a local session worked for, each with whether it is over for that session. An item and `session` may
    /// each have either name of one conversation (`lists_conversation`).
    pub(crate) fn worked_for(&self, session: &str) -> impl Iterator<Item = (&ItemRecord, bool)> {
        self.worker_bindings(None)
            .filter(move |(device, saved, ..)| {
                device.is_none()
                    && (same_local_worker(saved, session)
                        || lists_conversation(session, saved)
                        || lists_conversation(saved, session))
            })
            .map(|(.., finished, item)| (item, finished))
    }

    pub fn revoked_worker(&self, device: Option<&str>, tab: &str, session: Option<&str>) -> bool {
        self.revocations.contains(device, tab, session)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn full_reads(&self) -> usize {
        self.full_reads.get()
    }

    pub fn visible(&self, now: f64) -> impl Iterator<Item = &ItemRecord> {
        #[cfg(any(test, feature = "test-support"))]
        self.full_reads.set(self.full_reads.get() + 1);
        let access = self.access();
        self.items
            .iter()
            .filter(move |item| item.visible_at(now) && !access.blocked(&item.bot))
    }

    pub fn v1(&self, now: f64) -> Vec<ItemRecord> {
        self.visible(now).map(ItemRecord::v1).collect()
    }

    /// The newest event id of `bot`'s items (0 when none): where its Items tab is seen up to once opened.
    pub fn newest_event(&self, bot: &str, now: f64) -> u64 {
        self.visible(now)
            .filter(|item| item.bot == bot)
            .flat_map(|item| item.events.iter().rev().take(EVENTS_KEPT).map(|e| e.id))
            .max()
            .unwrap_or(0)
    }

    pub fn write_address(&self, bot: &str, key: &str) -> Result<&ItemRecord, String> {
        if key.trim().trim_start_matches('#').parse::<u32>().is_ok()
            && !self.numbers.last_issued.contains_key(bot)
        {
            return Err("Use the immutable item id from the list: this board has no complete number history.".into());
        }
        self.find(bot, key)
            .map_err(|e| format!("Could not look up the item: {e}"))?
            .ok_or_else(|| format!("No item \"{key}\" on this bot's board."))
    }

    pub(super) fn last_number(&self, bot: &str) -> u32 {
        if let Some(number) = self.numbers.last_issued.get(bot) {
            return *number;
        }
        self.items
            .iter()
            .filter(|item| item.bot == bot)
            .map(|item| item.number)
            .max()
            .unwrap_or(0)
    }

    #[cfg(test)]
    pub fn next_number(&self, bot: &str) -> u32 {
        self.last_number(bot).saturating_add(1)
    }

    pub fn get(&self, id: &str) -> Option<&ItemRecord> {
        let item = &self.items[*self.by_id.get(id)?];
        (!self.access().blocked(&item.bot)).then_some(item)
    }
}

pub use momo_base::clock::parse_iso;

#[test]
fn a_native_pass_without_a_fingerprint_is_stale() {
    let mut rows: Vec<ItemEvidence> = serde_json::from_value(serde_json::json!([
        {"source":"check","report":"r","command":"test","generation":1,
         "run":"one","status":"passed","passed":true},
        {"source":"check","report":"r","command":"lint","generation":1,
         "run":"two","status":"unknown"}
    ]))
    .unwrap();
    ItemRecord::refresh_checks(&mut rows);
    assert_eq!(rows[0].status, EvidenceStatus::Stale);
    assert_eq!(rows[0].passed, Some(true));
    assert_eq!(rows[1].status, EvidenceStatus::Unknown);
}
