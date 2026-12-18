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
use crate::agentctl::rules::mail::MailDelivery;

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
    content
        .strip_prefix("<momo-mail ")?
        .split_once("\n</momo-mail>")
        .map(|(body, _)| body)
}

impl OutboxMail {
    pub(crate) fn matches_done(&self, content: &str, details: &Value) -> bool {
        self.details["kind"] == "done"
            && self.details == *details
            && (self.content == content
                || matches!((report_body(&self.content), report_body(content)),
                (Some(kept), Some(new)) if kept == new))
    }
}

pub(crate) enum Registration {
    New,
    Retry(Box<OutboxMail>),
    Conflict,
}

/// Before a done replay the receiver may already have the original, or any
/// handoff whose reply was lost. Keep only the generated instructions, never
/// a second copy of the report or its attachments. Once the receiver answers,
/// the exact payload it took is the only one to resend.
#[derive(Default, serde::Deserialize, serde::Serialize)]
struct DoneReplay {
    #[serde(default)]
    confirmed: bool,
    // A settlement notification can also have its machine-generated body dated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default)]
    instructions: Vec<String>,
}

fn source_digest(content: &str, details: &Value) -> String {
    crate::sha256_hex(&serde_json::to_vec(&(content, details)).expect("JSON mail"))
}

struct State {
    file: Option<PathBuf>,
    now: Clock,
    /// Oldest first.
    entries: Vec<(OutboxMail, DoneReplay)>,
}

impl State {
    fn trim(&mut self) {
        let oldest = (self.now)() - MAIL_OUTBOX_TTL_MS;
        let before = self.entries.len();
        self.entries
            .retain(|(entry, _)| entry.at >= oldest && !entry.never_replayed());
        let mut changed = self.entries.len() != before;
        while self.entries.len() > MAIL_OUTBOX_MAX {
            self.entries.remove(0);
            changed = true;
        }
        if changed {
            self.save();
        }
    }

    fn save(&self) -> bool {
        let Some(file) = &self.file else { return true };
        let text = stringify(
            self.entries
                .iter()
                .map(|(mail, replay)| {
                    let mut value = mail.to_json();
                    if replay.confirmed || !replay.instructions.is_empty() {
                        value["doneReplay"] = serde_json::json!(replay);
                    }
                    value
                })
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
        if entry.never_replayed() {
            return Registration::New;
        }
        let mut state = self.state();
        if let Some((held, replay)) = state.entries.iter().find(|(held, _)| held.id == entry.id)
            && (replay.confirmed || !replay.instructions.is_empty())
        {
            // The sender tab may be gone. Its fallback id and the new attempt's
            // timestamp are not part of the report received by this session.
            if held.session_path == entry.session_path
                && held.device == entry.device
                && held.delivery == entry.delivery
                && held.attachments == entry.attachments
                && held.attachments_corrupt == entry.attachments_corrupt
                && (held.matches_done(&entry.content, &entry.details)
                    || replay.source.as_ref().is_some_and(|digest| {
                        *digest == source_digest(&entry.content, &entry.details)
                    }))
            {
                return Registration::Retry(Box::new(held.clone()));
            }
            return Registration::Conflict;
        }
        state.entries.retain(|(held, _)| held.id != entry.id);
        state.entries.push((entry, DoneReplay::default()));
        state.trim();
        state.save();
        Registration::New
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
            if !held.matches_done(accepted.0, accepted.1) {
                replay.source = Some(source_digest(original.0, original.1));
            }
            accepted.0.clone_into(&mut held.content);
            held.details.clone_from(accepted.1);
            replay.confirmed = true;
            replay.instructions.clear();
            state.save();
        }
    }

    /// A worker report accepted before its opener switched models still belongs
    /// to that conversation. Leave the id and the report itself untouched.
    pub fn promote_local_session(&self, old: &str, new: &str) {
        let mut state = self.state();
        let mut changed = false;
        for (entry, _) in &mut state.entries {
            if entry.device.is_none() && entry.session_path == old {
                new.clone_into(&mut entry.session_path);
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
        let Some((kept, _)) = state.entries.iter_mut().find(|(held, _)| held.id == id) else {
            return;
        };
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
        let mut state = self.state();
        let before = state.entries.len();
        state.entries.retain(|(held, _)| held.id != id);
        if state.entries.len() != before {
            state.save();
        }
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
        state.trim();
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
        if deps.held(&mail.session_path, mail.device.as_deref()) {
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
