//! A report reaches a busy receiver as a stock `aside`; stock journals it at the receiver's next step boundary, so an
//! omp killed first loses it (`mail-outbox.ts`). Main keeps each accepted report, per receiver session file (and paired
//! device), until the receiver's journal holds its id. Every pass asks the receiver's current omp again with the same
//! id: its bridge answers `{duplicate, journaled}` for an id it holds or queued and delivers one it has never seen.
//!
//! Kept in `<userData>/mail-outbox.json` (mode 0o600, newest `MAIL_OUTBOX_MAX`, none older than `MAIL_OUTBOX_TTL_MS`),
//! written when a report is accepted, never in a quit hook.
//!
//! Seams: the clock, and `RedeliverDeps` (the tab pool's `tabOf` and the receiver's bridge answer). The outbox is
//! internally locked (`&self`), so a pass may await the bridge while the host keeps reports. `RedeliverDeps::send`
//! answers `None` where the TypeScript promise rejected or answered nothing: either keeps the report for the next pass.

use crate::relock::Relock;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{Map, Value};

use super::attachments::{Attached, AttachedSet, read_attached};
use super::{
    Clock, THREE_DAYS_MS, js_number, number, object, read_array, string, stringify, system_clock,
    write_text,
};
use crate::agentctl::rules::mail::{MailDelivery, in_mail};

pub const MAIL_OUTBOX_MAX: usize = 100;
pub const MAIL_OUTBOX_TTL_MS: f64 = THREE_DAYS_MS;

#[derive(Debug, Clone, PartialEq)]
pub struct OutboxMail {
    /// The report's id (`details.id`): the key, and what the receiver's journal is asked for.
    pub id: String,
    /// The receiver's session file (a paired device's own path when `device` is set).
    pub session_path: String,
    pub device: Option<String>,
    /// The reporting session (its file, its tab id when it has none) and its computer: told when a delivery fails.
    pub from: Option<String>,
    pub from_device: Option<String>,
    pub content: String,
    /// What the transcript draws (any JSON value the file held; a report's own is an object).
    pub details: Value,
    pub delivery: MailDelivery,
    /// What the report carries: its pictures (bytes in the attachment store) and the files landed for its receiver.
    pub attachments: Option<AttachedSet>,
    /// Its record of attachments was damaged: it is never delivered as text alone.
    pub attachments_corrupt: bool,
    pub at: f64,
}

impl OutboxMail {
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".into(), self.id.clone().into());
        map.insert("sessionPath".into(), self.session_path.clone().into());
        if let Some(device) = self.device.as_ref().filter(|device| !device.is_empty()) {
            map.insert("device".into(), device.clone().into());
        }
        if let Some(from) = self.from.as_ref().filter(|from| !from.is_empty()) {
            map.insert("from".into(), from.clone().into());
        }
        if let Some(from_device) = self.from_device.as_ref().filter(|d| !d.is_empty()) {
            map.insert("fromDevice".into(), from_device.clone().into());
        }
        map.insert("content".into(), self.content.clone().into());
        map.insert("details".into(), self.details.clone());
        map.insert("delivery".into(), self.delivery.to_json());
        if let Some(attachments) = &self.attachments {
            map.insert("attachments".into(), attachments.to_json());
        }
        if self.attachments_corrupt {
            map.insert("attachmentsCorrupt".into(), true.into());
        }
        map.insert("at".into(), js_number(self.at));
        Value::Object(map)
    }
}

/// The field a routine's wake-up kept in the outbox carries to say it holds no turn scope (`runtime/wake.rs`).
pub const WAKE_SCOPE_FIELD: &str = "wakeScope";
/// [`WAKE_SCOPE_FIELD`]'s one value: an ordinary wake-up, sent again as any report is.
pub const WAKE_UNSCOPED: &str = "none";

impl OutboxMail {
    /// The wake-up of a turn a host-issued scope holds (`details.turnScope`, `runtime/wake.rs`).
    pub fn turn_scoped(&self) -> bool {
        self.details.get("turnScope").is_some()
    }

    /// A routine's wake-up (`runtime/wake.rs`): from `momo`, its id `wake-<run>`.
    fn routine_wake(&self) -> bool {
        self.id.starts_with("wake-")
            && self.details.get("id").and_then(Value::as_str) == Some(self.id.as_str())
            && self.details.get("from").and_then(Value::as_str) == Some("momo")
    }

    /// Never kept nor sent again: a scoped wake-up (sent again it would start a turn without its scope), and a routine's
    /// wake-up that does not say it holds none. An older build kept a bot's memory upkeep in the outbox as a plain
    /// wake-up, with nothing that tells it from another routine's, so only one this build marked is sent again (a
    /// routine's run fails anyway once its wake-up started no turn within its wait).
    pub fn never_replayed(&self) -> bool {
        self.turn_scoped()
            || (self.routine_wake()
                && self.details.get(WAKE_SCOPE_FIELD).and_then(Value::as_str)
                    != Some(WAKE_UNSCOPED))
    }
}

pub fn parse_entry(value: &Value) -> Option<OutboxMail> {
    let fields = object(value)?;
    let id = string(fields, "id").filter(|id| !id.is_empty())?;
    let session_path = string(fields, "sessionPath").filter(|path| !path.is_empty())?;
    let content = string(fields, "content")?;
    let details = fields
        .get("details")
        .filter(|details| object(details).is_some())?;
    let delivery = object(fields.get("delivery")?)?;
    let at = number(fields, "at")?;
    let (attachments, corrupt) = match read_attached(fields.get("attachments")) {
        Attached::None => (None, false),
        Attached::Set(set) => (Some(set), false),
        Attached::Corrupt => (None, true),
    };
    let trigger_turn = delivery.get("triggerTurn")?.as_bool()?;
    // `followUp`: what an earlier build kept; reports are asides now.
    let aside = match delivery.get("deliverAs") {
        None => false,
        Some(Value::String(kind)) if kind == "aside" || kind == "followUp" => true,
        Some(_) => return None,
    };
    Some(OutboxMail {
        id: id.to_owned(),
        session_path: session_path.to_owned(),
        device: string(fields, "device")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        from: string(fields, "from")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        from_device: string(fields, "fromDevice")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        content: content.to_owned(),
        details: details.clone(),
        delivery: MailDelivery {
            trigger_turn,
            aside,
        },
        attachments,
        attachments_corrupt: corrupt
            || fields.get("attachmentsCorrupt") == Some(&Value::Bool(true)),
        at,
    })
}

/// The closing tag is escaped inside the report by mail_text. Only the host's
/// generated instructions after it can change when the same report is posted again.
fn report_body(content: &str) -> Option<&str> {
    content.split_once("\n</momo-mail>").map(|(body, _)| body)
}

fn digest(value: impl serde::Serialize) -> String {
    crate::sha256_hex(&serde_json::to_vec(&value).expect("JSON mail"))
}

fn upload_lines(set: &AttachedSet) -> String {
    format!("\n{}", in_mail(&set.attached_lines().join("\n")))
}

fn split_uploads<'a>(body: &'a str, set: &AttachedSet) -> Option<(&'a str, &'a str)> {
    body.rsplit_once(&upload_lines(set))
        .filter(|(_, after)| after.is_empty() || after.starts_with('\n'))
}

type UploadLocations = Vec<(String, f64)>;

fn locations(set: &AttachedSet) -> UploadLocations {
    set.files
        .iter()
        .map(|f| (f.path.clone(), f.landed_at))
        .collect()
}

fn set_upload_paths(details: &mut Value, set: &AttachedSet, paths: Option<&UploadLocations>) {
    if let Some(listed) = details.get_mut("attachments").and_then(Value::as_array_mut) {
        for (i, (item, file)) in listed
            .iter_mut()
            .skip(set.images.len())
            .zip(&set.files)
            .enumerate()
        {
            if item["kind"] == "file" && item["path"] == file.path {
                item["path"] = paths.map_or(Value::Null, |paths| Value::String(paths[i].0.clone()));
            }
        }
    }
}

// A repeated tool call lands the same bytes in a new upload directory. Omit
// only the generated attachment lines and their matching display paths, never
// an occurrence in the author's text, changed files or checks.
fn done_digest(content: &str, details: &Value, attached: Option<&AttachedSet>) -> String {
    let attachments = attached.map(AttachedSet::identity);
    let body = report_body(content).and_then(|body| body.strip_prefix("<momo-mail "));
    let text = body.unwrap_or(content);
    let Some(set) = attached.filter(|set| !set.files.is_empty()) else {
        return digest((body.is_some(), text, details, attachments));
    };
    let parts =
        split_uploads(text, set).map_or((text, None), |(before, after)| (before, Some(after)));
    let mut details = details.clone();
    set_upload_paths(&mut details, set, None);
    digest((body.is_some(), parts, details, attachments))
}

impl OutboxMail {
    /// A sweep and a repeated report must make the same reversible change.
    pub(crate) fn refresh_uploads(&mut self, renewed: &AttachedSet) -> bool {
        self.attachments
            .as_ref()
            .is_some_and(|old| old.identity() == renewed.identity())
            && self.replace_uploads(locations(renewed))
    }

    // Change only the generated lines and display paths. The author may have
    // quoted one of the paths, and the sender tab or git status may have changed.
    fn replace_uploads(&mut self, locations: UploadLocations) -> bool {
        let Some(set) = self.attachments.as_mut() else {
            return false;
        };
        let body = report_body(&self.content).unwrap_or(&self.content);
        let Some((before, after)) = split_uploads(body, set) else {
            return false;
        };
        if locations.len() != set.files.len() {
            return false;
        }
        let range = before.len()..body.len() - after.len();
        set_upload_paths(&mut self.details, set, Some(&locations));
        for (file, (path, at)) in set.files.iter_mut().zip(locations) {
            file.path = path;
            file.landed_at = at;
        }
        self.content.replace_range(range, &upload_lines(set));
        true
    }

    fn done_digest(&self) -> String {
        done_digest(&self.content, &self.details, self.attachments.as_ref())
    }

    pub(crate) fn matches_done(
        &self,
        source: Option<&str>,
        content: &str,
        details: &Value,
        attached: Option<&AttachedSet>,
    ) -> bool {
        if self.attachments_corrupt || self.details["kind"] != "done" || details["kind"] != "done" {
            return false;
        }
        let key = done_digest(content, details, attached);
        // Older settlement notices stored a digest of just the exact text and details.
        key == self.done_digest()
            || source == Some(key.as_str())
            || source.is_some_and(|old| {
                self.attachments.as_ref().map(AttachedSet::identity)
                    == attached.map(AttachedSet::identity)
                    && old == digest((content, details))
            })
    }

    fn receipt_key(&self, key: &str) -> String {
        digest((
            &self.session_path,
            &self.device,
            self.delivery.to_json(),
            key,
        ))
    }

    pub(crate) fn scoped_report(&self, tab: &str, key: &str) -> String {
        self.receipt_key(&digest((
            &self.from,
            &self.from_device,
            tab,
            &self.details["dispatch"],
            key,
        )))
    }
}

pub(crate) enum Registration {
    New,
    Retry(Box<OutboxMail>),
    Settled,
    Conflict,
}

/// Before a done replay the receiver may already have the original, or any
/// handoff whose reply was lost. Keep only generated instructions and upload locations, never
/// a second copy of the report or its attachments. Once the receiver answers,
/// the exact payload it took is the only one to resend.
#[derive(Default, serde::Deserialize, serde::Serialize)]
struct DoneReplay {
    #[serde(default)]
    confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report: Option<String>,
    // The first report, before uploads moved or a settlement notice was dated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default)]
    instructions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    uploads: Vec<UploadLocations>,
}

impl DoneReplay {
    fn remember_upload(&mut self, old: &AttachedSet, new: &AttachedSet) {
        if !self.confirmed
            && old
                .files
                .iter()
                .zip(&new.files)
                .any(|(a, b)| a.path != b.path)
        {
            self.uploads.push(locations(old));
        }
    }

    fn active(&self) -> bool {
        self.confirmed
            || self.report.is_some()
            || self.source.is_some()
            || !self.instructions.is_empty()
            || !self.uploads.is_empty()
    }
}

// Once journaled, keep only scoped fingerprints. A restarted sender can post
// the original again after the worker and its generated guidance are gone.
#[derive(serde::Deserialize, serde::Serialize)]
struct DoneReceipt {
    id: String,
    at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    report: Option<String>,
    original: String,
    accepted: String,
}

struct State {
    file: Option<PathBuf>,
    now: Clock,
    /// Oldest first.
    entries: Vec<(OutboxMail, DoneReplay)>,
    receipts: Vec<DoneReceipt>,
}

impl State {
    fn trim(&mut self) -> bool {
        let oldest = (self.now)() - MAIL_OUTBOX_TTL_MS;
        let before = self.entries.len() + self.receipts.len();
        self.entries
            .retain(|(entry, _)| entry.at >= oldest && !entry.never_replayed());
        self.receipts.retain(|receipt| receipt.at >= oldest);
        self.entries
            .drain(..self.entries.len().saturating_sub(MAIL_OUTBOX_MAX));
        self.receipts
            .drain(..self.receipts.len().saturating_sub(MAIL_OUTBOX_MAX));
        self.entries.len() + self.receipts.len() != before
    }

    fn save(&self) -> bool {
        let Some(file) = &self.file else { return true };
        let text = stringify(
            self.entries
                .iter()
                .map(|(mail, replay)| {
                    let mut value = mail.to_json();
                    if replay.active() {
                        value["doneReplay"] = serde_json::json!(replay);
                    }
                    value
                })
                .chain(
                    self.receipts
                        .iter()
                        .map(|receipt| serde_json::json!({"doneReceipt":receipt})),
                )
                .collect(),
        );
        if let Err(error) = write_text(file, &text, Some(0o600)) {
            eprintln!("[mail-outbox] not saved: {error}");
            return false;
        }
        true
    }
}

pub struct MailOutbox {
    state: Mutex<State>,
}

impl MailOutbox {
    pub fn new(file: Option<PathBuf>) -> MailOutbox {
        MailOutbox::with_clock(file, system_clock())
    }

    pub fn with_clock(file: Option<PathBuf>, now: Clock) -> MailOutbox {
        let mut state = State {
            file,
            now,
            entries: Vec::new(),
            receipts: Vec::new(),
        };
        if let Some(file) = state.file.clone() {
            for item in read_array(&file) {
                if let Some(entry) = parse_entry(&item) {
                    let replay = item
                        .get("doneReplay")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    match state
                        .entries
                        .iter_mut()
                        .find(|(held, _)| held.id == entry.id)
                    {
                        Some(held) => *held = (entry, replay),
                        None => state.entries.push((entry, replay)),
                    }
                } else if let Some(receipt) = item.get("doneReceipt")
                    && let Ok(receipt) = serde_json::from_value(receipt.clone())
                {
                    state.receipts.push(receipt);
                }
            }
            // What an older build kept that is never sent again leaves the file at once.
            let before = state.entries.len();
            state.entries.retain(|(entry, _)| !entry.never_replayed());
            if state.entries.len() != before {
                state.save();
            }
        }
        MailOutbox {
            state: Mutex::new(state),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.relock()
    }

    /// A repeated done must use any versions the receiver could already hold.
    /// A scoped wake-up or one that does not say it holds no scope is never kept (`OutboxMail::never_replayed`).
    pub fn keep(&self, entry: OutboxMail) {
        self.register(entry);
    }

    pub(crate) fn register(&self, entry: OutboxMail) -> Registration {
        self.register_report(entry, None, &[])
    }

    pub(crate) fn register_report(
        &self,
        entry: OutboxMail,
        report_key: Option<&str>,
        former_ids: &[String],
    ) -> Registration {
        if entry.never_replayed() {
            return Registration::New;
        }
        // Try the host's former ids only in this same session and device scope.
        let scoped = |tab: &str| report_key.map(|key| entry.scoped_report(tab, key));
        let report = entry.details["from"].as_str().and_then(scoped);
        let matches_report = |key: &String| {
            report.as_ref() == Some(key)
                || former_ids.iter().any(|id| scoped(id).as_ref() == Some(key))
        };
        let mut state = self.state();
        if let Some(receipt) = state
            .receipts
            .iter()
            .find(|r| r.id == entry.id && r.at >= (state.now)() - MAIL_OUTBOX_TTL_MS)
        {
            let same = receipt.report.as_ref().map_or_else(
                || {
                    let key = entry.receipt_key(&entry.done_digest());
                    key == receipt.original || key == receipt.accepted
                },
                matches_report,
            );
            return if !entry.attachments_corrupt && same {
                Registration::Settled
            } else {
                Registration::Conflict
            };
        }
        let now = (state.now)();
        if let Some((held, replay)) = state
            .entries
            .iter_mut()
            .find(|(held, _)| held.id == entry.id)
            && replay.active()
        {
            // The sender tab may be gone. Its fallback id and the new attempt's
            // timestamp are not part of the report received by this session.
            if held.session_path == entry.session_path
                && held.device == entry.device
                && held.delivery == entry.delivery
                && !entry.attachments_corrupt
                && !held.attachments_corrupt
                && replay.report.as_ref().map_or_else(
                    || {
                        held.matches_done(
                            replay.source.as_deref(),
                            &entry.content,
                            &entry.details,
                            entry.attachments.as_ref(),
                        )
                    },
                    matches_report,
                )
            {
                let mut retry = held.clone();
                let fresh = |set: &AttachedSet| set.files.iter().all(|f| f.fresh(now));
                if !replay.confirmed
                    && let (Some(old), Some(new)) = (&held.attachments, &entry.attachments)
                    && !fresh(old)
                    && fresh(new)
                    && retry.refresh_uploads(new)
                {
                    replay.remember_upload(old, new);
                    *held = retry.clone();
                    state.save();
                }
                return Registration::Retry(Box::new(retry));
            }
            return Registration::Conflict;
        }
        state.entries.retain(|(held, _)| held.id != entry.id);
        state.entries.push((
            entry,
            DoneReplay {
                report,
                ..Default::default()
            },
        ));
        state.trim();
        state.save();
        Registration::New
    }

    pub(crate) fn done_source(
        &self,
        mail: &OutboxMail,
    ) -> Option<(Option<String>, Option<String>)> {
        let state = self.state();
        let (_, replay) = state.entries.iter().find(|(held, _)| held == mail)?;
        Some((replay.source.clone(), replay.report.clone()))
    }

    /// An accepted delivery still awaiting journaling, or the receipt kept after journaling.
    pub(crate) fn delivered_done_id(&self, id: &str) -> bool {
        let state = self.state();
        state.receipts.iter().any(|receipt| receipt.id == id)
            || state
                .entries
                .iter()
                .any(|(mail, replay)| mail.id == id && replay.confirmed)
    }

    pub(crate) fn confirmed_done(&self, mail: &OutboxMail) -> bool {
        self.state()
            .entries
            .iter()
            .any(|(held, replay)| held == mail && replay.confirmed)
    }

    // Only after a receiver conflict: it may have taken the previous upload
    // before the sender lost the reply. Keep that version through a restart.
    pub(crate) fn previous_upload(&self, mail: &OutboxMail) -> Option<OutboxMail> {
        let mut state = self.state();
        let (held, replay) = state
            .entries
            .iter_mut()
            .find(|(held, replay)| held == mail && !replay.confirmed)?;
        if !held.replace_uploads(replay.uploads.last()?.clone()) {
            return None;
        }
        replay.uploads.pop();
        let retry = held.clone();
        state.save();
        Some(retry)
    }

    /// Newest first. An empty list means the receiver already took the saved bytes.
    /// Save before handing off, so a crash before the reply cannot lose this version.
    pub fn done_instructions(&self, mail: &OutboxMail, guidance: String) -> Option<Vec<String>> {
        let mut state = self.state();
        let index = state.entries.iter().position(|(held, _)| held == mail)?;
        let replay = &mut state.entries[index].1;
        if replay.confirmed {
            return Some(Vec::new());
        }
        let mut attempts = vec![guidance.clone()];
        attempts.extend(
            replay
                .instructions
                .iter()
                .rev()
                .filter(|text| **text != guidance)
                .cloned(),
        );
        if !replay.instructions.contains(&guidance) {
            replay.instructions.push(guidance);
            if !state.save() {
                state.entries[index].1.instructions.pop();
                return None;
            }
        }
        Some(attempts)
    }

    /// Even a queued wake identifies the exact report to retry. A replacement
    /// under the same id cannot inherit another report's acknowledgement.
    pub fn confirm_done(&self, id: &str, original: (&str, &Value), accepted: (&str, &Value)) {
        let mut state = self.state();
        let Some((held, replay)) = state.entries.iter_mut().find(|(mail, _)| {
            mail.id == id && mail.content == original.0 && mail.details == *original.1
        }) else {
            return;
        };
        if !replay.confirmed {
            if original != accepted || held.attachments.is_some() || replay.report.is_some() {
                replay.source.get_or_insert_with(|| held.done_digest());
            }
            accepted.0.clone_into(&mut held.content);
            held.details.clone_from(accepted.1);
            replay.confirmed = true;
            replay.instructions.clear();
            replay.uploads.clear();
            state.save();
        }
    }

    /// A worker report accepted before its opener switched models still belongs
    /// to that conversation. Leave the id and the report itself untouched. Mail bound to that session (`itemSession`)
    /// is bound to its new name: its receiver refuses any other.
    pub fn promote_local_session(&self, old: &str, new: &str) {
        let mut state = self.state();
        let mut changed = false;
        for (entry, _) in &mut state.entries {
            if entry.device.is_none() && entry.session_path == old {
                new.clone_into(&mut entry.session_path);
                if entry.details["itemSession"] == old {
                    entry.details["itemSession"] = new.into();
                }
                changed = true;
            }
            if entry.from_device.is_none() && entry.from.as_deref() == Some(old) {
                entry.from = Some(new.into());
                changed = true;
            }
        }
        if changed {
            state.save();
        }
    }

    /// The files of a report landed again (their uploads were deleted): its text and files as they stand now.
    pub fn relanded(&self, id: &str, content: &str, details: &Value, attachments: &AttachedSet) {
        let mut state = self.state();
        let Some((kept, replay)) = state.entries.iter_mut().find(|(held, _)| held.id == id) else {
            return;
        };
        if kept.details["kind"] == "done" {
            if replay.confirmed && (kept.content != content || kept.details != *details) {
                return;
            }
            if let Some(old) = &kept.attachments {
                replay.remember_upload(old, attachments);
            }
            replay.source.get_or_insert_with(|| kept.done_digest());
        }
        kept.content = content.to_owned();
        kept.details = details.clone();
        kept.attachments = Some(attachments.clone());
        state.save();
    }

    /// The SHA-256 of every attachment a report still waiting names: what the attachment store must keep.
    pub fn attachment_shas(&self) -> std::collections::HashSet<String> {
        self.pending()
            .iter()
            .flat_map(|entry| entry.attachments.iter())
            .flat_map(|set| set.shas().map(str::to_owned))
            .collect()
    }

    /// The receiver's journal holds `id`: nothing more to do for it.
    pub fn settle(&self, id: &str) {
        self.remove(id, true);
    }

    /// Whether the report `id` still waits for its receiver's journal.
    pub fn holds(&self, id: &str) -> bool {
        self.state().entries.iter().any(|(held, _)| held.id == id)
    }

    pub(crate) fn discard(&self, id: &str) {
        self.remove(id, false);
    }

    fn remove(&self, id: &str, journaled: bool) {
        let mut state = self.state();
        let Some(index) = state.entries.iter().position(|(held, _)| held.id == id) else {
            return;
        };
        let (mail, replay) = state.entries.remove(index);
        if journaled
            && replay.confirmed
            && let Some(source) = replay.source
        {
            state.receipts.push(DoneReceipt {
                id: mail.id.clone(),
                at: mail.at,
                report: replay.report,
                original: mail.receipt_key(&source),
                accepted: mail.receipt_key(&mail.done_digest()),
            });
            state.trim();
        }
        state.save();
    }

    /// The chat at `session_path` on this computer moved to another account or backend, and the session it left
    /// already held `ids` (its journal took them, and the move hands its conversation on): they are settled, so none is
    /// sent again to the session that took over, whose own journal never held them.
    pub fn settle_held(&self, session_path: &str, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let mut state = self.state();
        let before = state.entries.len();
        state.entries.retain(|(held, _)| {
            held.device.is_some() || held.session_path != session_path || !ids.contains(&held.id)
        });
        if state.entries.len() != before {
            state.save();
        }
    }

    /// The reports still waiting for their receiver's journal, oldest first; one past its age is dropped.
    pub fn pending(&self) -> Vec<OutboxMail> {
        let mut state = self.state();
        if state.trim() {
            state.save();
        }
        state.entries.iter().map(|(mail, _)| mail.clone()).collect()
    }
}

/// The receiver's bridge answer to a report (`agent_control_mail`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MailAnswer {
    pub duplicate: bool,
    pub journaled: bool,
}

pub trait RedeliverDeps: Sync {
    /// The live tab holding the receiver's session now (it has a new id after a relaunch), if any.
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String>;
    /// The receiver is a paused bot's chat: its mail stays kept, not handed over, until the bot is resumed.
    fn held(&self, _session_path: &str, _device: Option<&str>) -> bool {
        false
    }
    /// A held group report must resolve its room again even if no tab survived.
    /// Return true when the route owns delivery and the old tab must not get a copy.
    fn reroute(&self, _mail: &OutboxMail) -> impl Future<Output = bool> + Send {
        std::future::ready(false)
    }
    /// The receiver's bridge answer to the report; `None` when it could not be asked or said nothing.
    fn send(
        &self,
        tab_id: &str,
        mail: &OutboxMail,
    ) -> impl Future<Output = Option<MailAnswer>> + Send;
}

/// One pass over the outbox: each report whose receiver has a live tab and is not held is sent again with its id. An
/// answer that says the journal holds it settles it; any other answer keeps it for the next pass.
pub async fn redeliver_mail<D: RedeliverDeps>(outbox: &MailOutbox, deps: &D) {
    for mail in outbox.pending() {
        if deps.held(&mail.session_path, mail.device.as_deref()) || deps.reroute(&mail).await {
            continue;
        }
        let Some(tab_id) = deps.tab_of(&mail.session_path, mail.device.as_deref()) else {
            continue;
        };
        if let Some(answer) = deps.send(&tab_id, &mail).await
            && answer.duplicate
            && answer.journaled
        {
            outbox.settle(&mail.id);
        }
    }
}

impl MailOutbox {
    /// The reports kept for `session_path` on this computer (a paused bot's held mail).
    pub fn kept_for(&self, session_path: &str) -> Vec<OutboxMail> {
        self.pending()
            .into_iter()
            .filter(|mail| mail.session_path == session_path && mail.device.is_none())
            .collect()
    }
}
