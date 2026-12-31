//! A message one session sends another (`momo_session_send`) reaches a busy receiver as an aside, which its omp
//! holds in memory and journals only when its loop takes it, so an omp that ends first loses it (`send-outbox.ts`).
//! Main keeps each message, per receiver session file (and paired device), until the receiver's journal holds its
//! marker. It remembers which omp process it handed the message to: that omp still holds it, so it is never sent there
//! again; a different omp (a relaunch's) gets it once, in the order sent. An omp that holds it no more while idle with
//! nothing queued lets it go.
//!
//! Kept in `<userData>/send-outbox.json` (mode 0o600, written when a message is handed over, never in a quit hook),
//! the newest `SEND_OUTBOX_MAX` per receiver, none older than `SEND_OUTBOX_TTL_MS`.
//!
//! Seams: the clock, and `OwedDeps` for what `deliver_owed` asks of the tab pool and the receiver's omp: its methods
//! answer `None`/`Refused`/`false` where the TypeScript promise rejected (the TypeScript caught every rejection as
//! those). The outbox is internally locked (`&self` methods) so a delivery may hold it across its awaits; `lane` runs
//! work for one receiver at a time (a `tokio` mutex per key, first come first served).

use crate::relock::Relock;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value};

use super::attachments::{Attached, AttachedSet, attached_sig, read_attached};
use super::{
    Clock, THREE_DAYS_MS, js_number, number, object, read_array, string, stringify, system_clock,
    write_text,
};

pub const SEND_OUTBOX_MAX: usize = 200;
pub const SEND_OUTBOX_TTL_MS: f64 = THREE_DAYS_MS;

#[derive(Debug, Clone, PartialEq)]
pub struct OutboxSend {
    /// The marker the message carries: what the receiver's journal is asked for.
    pub mark: String,
    /// The dispatch number of an opener's message to its child (`dN`).
    pub dispatch: Option<i64>,
    /// The receiver's session file (a paired device's own path when `device` is set).
    pub session_path: String,
    pub device: Option<String>,
    /// The sender's session file (its tab id when it has none).
    pub from: String,
    /// The computer the sender's session runs on, when a paired device's: where it is told a delivery failed.
    pub from_device: Option<String>,
    /// What the sender wrote.
    pub body: String,
    /// The prompt as sent: wrapped, with its markers.
    pub message: String,
    /// What the message carries: its pictures (bytes in the attachment store) and the files landed for its receiver.
    pub attachments: Option<AttachedSet>,
    /// Its record of attachments was damaged: it is never delivered as text alone.
    pub attachments_corrupt: bool,
    /// An open's first message: the commands that set its new child up (`agent_control_worker`, `set_model`),
    /// sent again, before the message, to an omp other than the one first handed it (a relaunch
    /// between the open's tab and its first message). Each is idempotent.
    pub before: Vec<Value>,
    /// An open's first message in goal mode: handed over as stock's `set_goal {objective: body}`, settled once stock
    /// took it (its goal entry carries no marker the journal check could find).
    pub goal: bool,
    /// The receiver omp it was handed to, or `tab:<tab id>`; absent: not handed to any omp yet.
    pub instance: Option<String>,
    pub at: f64,
    /// `instance` set after the entry was made lands after `at` in the file, as an assignment to an object did.
    instance_last: bool,
}

impl OutboxSend {
    /// An entry as the service makes one (no instance yet).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mark: String,
        dispatch: Option<i64>,
        session_path: String,
        device: Option<String>,
        from: String,
        body: String,
        message: String,
        at: f64,
    ) -> OutboxSend {
        OutboxSend {
            mark,
            dispatch,
            session_path,
            device: device.filter(|device| !device.is_empty()),
            from,
            from_device: None,
            body,
            message,
            attachments: None,
            attachments_corrupt: false,
            before: Vec::new(),
            goal: false,
            instance: None,
            at,
            instance_last: false,
        }
    }

    fn addressed_to(&self, path: &str, device: Option<&str>) -> bool {
        self.session_path == path && self.device.as_deref() == device.filter(|d| !d.is_empty())
    }

    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("mark".into(), self.mark.clone().into());
        if let Some(dispatch) = self.dispatch {
            map.insert("dispatch".into(), dispatch.into());
        }
        map.insert("sessionPath".into(), self.session_path.clone().into());
        if let Some(device) = &self.device {
            map.insert("device".into(), device.clone().into());
        }
        map.insert("from".into(), self.from.clone().into());
        if let Some(from_device) = &self.from_device {
            map.insert("fromDevice".into(), from_device.clone().into());
        }
        map.insert("body".into(), self.body.clone().into());
        map.insert("message".into(), self.message.clone().into());
        if let Some(attachments) = &self.attachments {
            map.insert("attachments".into(), attachments.to_json());
        }
        if self.attachments_corrupt {
            map.insert("attachmentsCorrupt".into(), true.into());
        }
        // Every message is handed over the one way; the key stays for an earlier build reading this file.
        map.insert("streamingBehavior".into(), "steer".into());
        if !self.before.is_empty() {
            map.insert("before".into(), Value::Array(self.before.clone()));
        }
        if self.goal {
            map.insert("goal".into(), true.into());
        }
        if let Some(instance) = self.instance.as_ref().filter(|_| !self.instance_last) {
            map.insert("instance".into(), instance.clone().into());
        }
        map.insert("at".into(), js_number(self.at));
        if let Some(instance) = self.instance.as_ref().filter(|_| self.instance_last) {
            map.insert("instance".into(), instance.clone().into());
        }
        Value::Object(map)
    }
}

/// What the receiver's bridge answers about markers (`agent_control_sent`).
#[derive(Debug, Clone, PartialEq)]
pub struct SentAnswer {
    pub instance: String,
    pub journaled: Vec<String>,
    pub withdrawn: Vec<String>,
}

/// A receiver session: its file on the computer it is saved on.
pub fn receiver_key(session_path: &str, device: Option<&str>) -> String {
    format!("{}\n{session_path}", device.unwrap_or(""))
}

fn entry_key(session_path: &str, device: Option<&str>, mark: &str) -> String {
    format!("{}\n{mark}", receiver_key(session_path, device))
}

fn key_of(entry: &OutboxSend) -> String {
    entry_key(&entry.session_path, entry.device.as_deref(), &entry.mark)
}

pub fn parse_entry(value: &Value) -> Option<OutboxSend> {
    let fields = object(value)?;
    let mark = string(fields, "mark").filter(|mark| !mark.is_empty())?;
    let session_path = string(fields, "sessionPath").filter(|path| !path.is_empty())?;
    let from = string(fields, "from")?;
    let body = string(fields, "body")?;
    let message = string(fields, "message").filter(|message| !message.is_empty())?;
    // `followUp`: what an earlier build kept for a message asked to wait for the turn's end; it goes as every other.
    if !matches!(string(fields, "streamingBehavior")?, "steer" | "followUp") {
        return None;
    }
    let at = number(fields, "at")?;
    // A record of attachments that cannot be read never reads as "none": the message would go without them.
    let (attachments, corrupt) = match read_attached(fields.get("attachments")) {
        Attached::None => (None, false),
        Attached::Set(set) => (Some(set), false),
        Attached::Corrupt => (None, true),
    };
    let dispatch = number(fields, "dispatch")
        .filter(|n| n.fract() == 0.0)
        .map(|n| n as i64);
    Some(OutboxSend {
        mark: mark.to_owned(),
        dispatch,
        session_path: session_path.to_owned(),
        device: string(fields, "device")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        from: from.to_owned(),
        from_device: string(fields, "fromDevice")
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        body: body.to_owned(),
        message: message.to_owned(),
        attachments,
        attachments_corrupt: corrupt
            || fields.get("attachmentsCorrupt") == Some(&Value::Bool(true)),
        before: fields
            .get("before")
            .and_then(Value::as_array)
            .map(|commands| {
                commands
                    .iter()
                    .filter(|command| command.is_object())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
        goal: fields.get("goal") == Some(&Value::Bool(true)),
        instance: string(fields, "instance")
            .filter(|i| !i.is_empty())
            .map(str::to_owned),
        at,
        instance_last: false,
    })
}

/// Stock prompts and in-turn instructions have no native input checkpoint.
/// Retain only the receiver and digest after both handoff and journal confirmation.
/// These rows have no send marker or body and cannot be replayed as commands.
const RECEIPTS_MAX: usize = 1000;

#[derive(serde::Serialize, serde::Deserialize)]
struct Receipt {
    receiver: String,
    delivered: String,
}

struct State {
    receipts: VecDeque<Receipt>,
    file: Option<PathBuf>,
    now: Clock,
    /// Oldest first.
    entries: Vec<(String, OutboxSend)>,
}

pub struct SendOutbox {
    state: Mutex<State>,
    /// One delivery at a time per receiver session.
    lanes: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl State {
    fn position(&self, key: &str) -> Option<usize> {
        self.entries.iter().position(|(held, _)| held == key)
    }

    fn trim(&mut self) {
        let before = self.entries.len();
        self.retain_recent();
        if self.entries.len() != before {
            self.save();
        }
    }

    fn retain_recent(&mut self) {
        let oldest = (self.now)() - SEND_OUTBOX_TTL_MS;
        self.entries.retain(|(_, entry)| entry.at >= oldest);
    }

    fn text(
        &self,
        additional: Option<&OutboxSend>,
        mut keep: impl FnMut(&OutboxSend) -> bool,
    ) -> String {
        stringify(
            self.entries
                .iter()
                .map(|(_, entry)| entry)
                .filter(|entry| keep(entry))
                .chain(additional)
                .map(OutboxSend::to_json)
                .chain(self.receipts.iter().map(|r| serde_json::json!(r)))
                .collect(),
        )
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let text = self.text(None, |_| true);
        if let Err(error) = write_text(file, &text, Some(0o600)) {
            eprintln!("[send-outbox] not saved: {error}");
        }
    }

    fn pending(&mut self) -> Vec<OutboxSend> {
        self.trim();
        self.entries
            .iter()
            .map(|(_, entry)| entry.clone())
            .collect()
    }
}

impl SendOutbox {
    pub fn new(file: Option<PathBuf>) -> SendOutbox {
        SendOutbox::with_clock(file, system_clock())
    }

    pub fn with_clock(file: Option<PathBuf>, now: Clock) -> SendOutbox {
        let mut state = State {
            receipts: VecDeque::new(),
            file,
            now,
            entries: Vec::new(),
        };
        if let Some(file) = state.file.clone() {
            for item in read_array(&file) {
                if let Some(entry) = parse_entry(&item) {
                    let key = key_of(&entry);
                    match state.position(&key) {
                        Some(at) => state.entries[at].1 = entry,
                        None => state.entries.push((key, entry)),
                    }
                } else if let Ok(receipt) = serde_json::from_value::<Receipt>(item) {
                    state.receipts.push_back(receipt);
                    if state.receipts.len() > RECEIPTS_MAX {
                        state.receipts.pop_front();
                    }
                }
            }
        }
        SendOutbox {
            state: Mutex::new(state),
            lanes: Mutex::new(HashMap::new()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.relock()
    }

    /// Commit the marker, dispatch number and body together. A rejected write must not be
    /// replayed later by the disk-full retry loop or published to the mailbox.
    pub fn try_keep(&self, entry: OutboxSend) -> Result<(), String> {
        let mut state = self.state();
        let key = key_of(&entry);
        state.retain_recent();
        if state.position(&key).is_some() {
            return Err("A message with this marker is already pending.".into());
        }
        // deliver_owed already settles journal receipts when the receiver is reachable.
        // Keep the newest pending sends for this receiver, even after two addresses merge.
        let same_receiver =
            |held: &OutboxSend| held.addressed_to(&entry.session_path, entry.device.as_deref());
        let pending = state
            .entries
            .iter()
            .filter(|(_, held)| same_receiver(held))
            .count();
        let excess = pending.saturating_sub(SEND_OUTBOX_MAX - 1);
        // Run the same oldest-first selection for disk and memory. A failed commit
        // must leave every pending send available for the next delivery.
        let survivors = || {
            let mut left = excess;
            move |held: &OutboxSend| {
                if left > 0 && same_receiver(held) {
                    left -= 1;
                    return false;
                }
                true
            }
        };
        if let Some(file) = &state.file {
            let text = state.text(Some(&entry), survivors());
            crate::disk::saves::SAVES
                .commit(file, text.as_bytes(), 0o600)
                .map_err(|error| {
                    format!("Could not queue the session message: {}", error.message)
                })?;
        }
        if excess > 0 {
            let mut keep = survivors();
            state.entries.retain(|(_, held)| keep(held));
        }
        state.entries.push((key, entry));
        Ok(())
    }

    /// A native lane can acquire its permanent address after the first prompt, or
    /// replace it on a backend switch. Keep both ends of local deliveries reachable.
    pub fn promote_local_session(&self, old: &str, new: &str) {
        if old == new || old.is_empty() || new.is_empty() {
            return;
        }
        let mut state = self.state();
        let mut changed = false;
        for receipt in &mut state.receipts {
            if receipt.receiver == old {
                receipt.receiver = new.to_owned();
                changed = true;
            }
        }
        for (key, entry) in &mut state.entries {
            if entry.from_device.is_none() && entry.from == old {
                entry.from = new.to_owned();
                changed = true;
            }
            if entry.device.is_none() && entry.session_path == old {
                entry.session_path = new.to_owned();
                *key = key_of(entry);
                changed = true;
            }
        }
        if changed {
            state.save();
        }
    }

    #[cfg(test)]
    pub fn keep(&self, entry: OutboxSend) {
        // Legacy capture replay also covers replacing a marker and trimming
        // an overflowing file. New sends apply the limit per receiver.
        let mut state = self.state();
        let key = key_of(&entry);
        if let Some(at) = state.position(&key) {
            state.entries.remove(at);
        }
        state.entries.push((key, entry));
        state.retain_recent();
        // The legacy capture evicted the oldest message on overflow.
        let excess = state.entries.len().saturating_sub(SEND_OUTBOX_MAX);
        state.entries.drain(..excess);
        state.save();
    }

    /// The message is in the hands of the omp `instance` (it queues or runs it).
    pub fn handed(&self, entry: &OutboxSend, instance: &str) {
        let mut state = self.state();
        let Some(at) = state.position(&key_of(entry)) else {
            return;
        };
        let kept = &mut state.entries[at].1;
        if kept.instance.as_deref() == Some(instance) {
            return;
        }
        if kept.instance.is_none() {
            kept.instance_last = true;
        }
        kept.instance = Some(instance.to_owned());
        state.save();
    }

    /// The receiver's journal holds it (or it will never be owed again): nothing more to do.
    pub fn settle(&self, session_path: &str, device: Option<&str>, mark: &str) {
        self.settle_matching(session_path, device, false, |held| held == mark);
    }

    fn settle_matching(
        &self,
        path: &str,
        device: Option<&str>,
        received: bool,
        matches: impl Fn(&str) -> bool,
    ) {
        let mut state = self.state();
        let before = state.entries.len();
        let State {
            entries, receipts, ..
        } = &mut *state;
        entries.retain(|(_, entry)| {
            if !entry.addressed_to(path, device) || !matches(&entry.mark) {
                return true;
            }
            if received
                && entry.device.is_none()
                && entry.instance.is_some()
                && entry.dispatch.is_some()
                && entry.attachments.is_none()
                && !entry.attachments_corrupt
                && !entry.goal
                && crate::agentctl::service::wrap::parse_agent_message(&entry.message).is_some()
            {
                receipts.push_back(Receipt {
                    receiver: entry.session_path.clone(),
                    delivered: crate::sha256_hex(entry.message.as_bytes()),
                });
                if receipts.len() > RECEIPTS_MAX {
                    receipts.pop_front();
                }
            }
            false
        });
        if state.entries.len() != before {
            state.save();
        }
    }

    pub(crate) fn delivered_inputs(&self, session: &str) -> HashSet<String> {
        self.state()
            .receipts
            .iter()
            .filter(|r| {
                super::items::same_local_worker(&r.receiver, session)
                    || super::items::lists_conversation(session, &r.receiver)
            })
            .map(|r| r.delivered.clone())
            .collect()
    }

    /// Every message still owed, oldest first.
    pub fn pending(&self) -> Vec<OutboxSend> {
        self.state().pending()
    }

    /// Only a fresh open queues the worker command before its first prompt. A reopen or hand never does.
    pub fn opened_worker(&self, from: &str, device: Option<&str>, path: &str) -> bool {
        let state = self.state();
        let oldest = (state.now)() - SEND_OUTBOX_TTL_MS;
        state.entries.iter().any(|(_, entry)| {
            entry.at >= oldest
                && entry.from_device.is_none()
                && entry.from == from
                && entry.device.as_deref() == device
                && entry.session_path == path
                && entry.before.iter().any(|command| {
                    command.get("type").and_then(Value::as_str) == Some("agent_control_worker")
                })
        })
    }

    /// The messages still owed to one receiver session, oldest first.
    pub fn owed_to(&self, session_path: &str, device: Option<&str>) -> Vec<OutboxSend> {
        let mut state = self.state();
        state.trim();
        state
            .entries
            .iter()
            .filter(|(_, entry)| entry.addressed_to(session_path, device))
            .map(|(_, entry)| entry.clone())
            .collect()
    }

    /// The highest dispatch number still owed to a receiver (0: none), above which a new dispatch is numbered.
    pub fn last_dispatch(&self, session_path: &str, device: Option<&str>) -> i64 {
        self.owed_to(session_path, device)
            .iter()
            .map(|entry| entry.dispatch.unwrap_or(0))
            .fold(0, i64::max)
    }

    /// The same message (and the same attachments, `sig`: `attached_sig`) from the same sender, still owed to the
    /// receiver: a resend joins it.
    pub fn waiting(
        &self,
        from: &str,
        session_path: &str,
        device: Option<&str>,
        body: &str,
        sig: &str,
    ) -> Option<OutboxSend> {
        self.owed_to(session_path, device)
            .into_iter()
            .find(|entry| {
                entry.from == from
                    && entry.body == body
                    && attached_sig(entry.attachments.as_ref()) == sig
            })
    }

    /// The files of a message landed again (their uploads were deleted): its text and files as they stand now.
    pub fn relanded(&self, entry: &OutboxSend, message: &str, attachments: &AttachedSet) {
        let mut state = self.state();
        let Some(at) = state.position(&key_of(entry)) else {
            return;
        };
        let kept = &mut state.entries[at].1;
        kept.message = message.to_owned();
        kept.attachments = Some(attachments.clone());
        state.save();
    }

    /// The SHA-256 of every attachment a message still owed names: what the attachment store must keep.
    pub fn attachment_shas(&self) -> std::collections::HashSet<String> {
        self.pending()
            .iter()
            .flat_map(|entry| entry.attachments.iter())
            .flat_map(|set| set.shas().map(str::to_owned))
            .collect()
    }

    /// Run `work` alone for one receiver session (deliveries to it never overlap).
    pub async fn lane<T>(&self, key: &str, work: impl Future<Output = T>) -> T {
        let lane = {
            let mut lanes = self.lanes.relock();
            lanes.entry(key.to_owned()).or_default().clone()
        };
        let result = {
            let _alone = lane.lock().await;
            work.await
        };
        let mut lanes = self.lanes.relock();
        // Ours and the map's are the only handles left: nobody waits on it.
        if Arc::strong_count(&lane) == 2 {
            lanes.remove(key);
        }
        result
    }
}

/// How handing a prompt over went: taken (or queued behind a command still running there), or refused or unsent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOver {
    Handed,
    Refused,
}

/// What `deliver_owed` asks of main (`OwedDeps`).
pub trait OwedDeps: Sync {
    /// The live tab holding the receiver's session now (a new id after a relaunch); none while it is not open or
    /// starting.
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String>;
    /// The receiver's bridge about the markers; `None` when it cannot be asked (starting, going away).
    fn sent(
        &self,
        tab_id: &str,
        marks: &[String],
    ) -> impl Future<Output = Option<SentAnswer>> + Send;
    /// An owed dispatch recovered from disk. Only the journal proves receipt.
    fn dispatch(&self, _tab_id: &str, _number: u64, _received: bool) {}
    /// Hand the prompt to the receiver's omp.
    fn prompt(&self, tab_id: &str, entry: &OutboxSend) -> impl Future<Output = HandOver> + Send;
    /// The receiver's omp is idle with nothing queued: a message it held and did not journal was withdrawn.
    fn drained(&self, tab_id: &str) -> impl Future<Output = bool> + Send;
}

/// Hand one receiver session what is still owed to it, in order: settle what its journal holds; leave what its
/// current omp already holds; send the rest to it once. Stops at the first message it cannot hand over. Resolves true
/// when nothing owed is left unhanded. Run inside the receiver's lane.
pub async fn deliver_owed<D: OwedDeps>(
    outbox: &SendOutbox,
    deps: &D,
    session_path: &str,
    device: Option<&str>,
) -> bool {
    let owed = outbox.owed_to(session_path, device);
    if owed.is_empty() {
        return true;
    }
    let Some(tab_id) = deps.tab_of(session_path, device) else {
        return false;
    };
    let marks: Vec<String> = owed.iter().map(|entry| entry.mark.clone()).collect();
    let Some(answer) = deps.sent(&tab_id, &marks).await else {
        return false;
    };
    // A refusal stops later handoffs, but the journal already proves receipt
    // of every matching marker. Release those slots together in one write.
    let received: HashSet<_> = answer.journaled.iter().map(String::as_str).collect();
    for entry in &owed {
        if let Some(number) = entry.dispatch.filter(|n| *n > 0) {
            deps.dispatch(
                &tab_id,
                number as u64,
                received.contains(entry.mark.as_str()),
            );
        }
    }
    if !received.is_empty() {
        outbox.settle_matching(session_path, device, true, |mark| received.contains(mark));
    }
    // A Stop before the next sweep must survive a new process. These
    // requests are terminal but never count as delivered worker inputs.
    if !answer.withdrawn.is_empty() {
        outbox.settle_matching(session_path, device, false, |mark| {
            answer.withdrawn.iter().any(|m| m == mark)
        });
    }
    let same_tab = format!("tab:{tab_id}");
    let mut drained: Option<bool> = None;
    for entry in owed.iter().filter(|entry| {
        !received.contains(entry.mark.as_str()) && !answer.withdrawn.contains(&entry.mark)
    }) {
        if entry.instance.as_deref() == Some(answer.instance.as_str())
            || entry.instance.as_deref() == Some(same_tab.as_str())
        {
            outbox.handed(entry, &answer.instance);
            // Its omp holds it no more and never journaled it: withdrawn from the queue.
            let gone = match drained {
                Some(known) => known,
                None => {
                    let asked = deps.drained(&tab_id).await;
                    drained = Some(asked);
                    asked
                }
            };
            if gone {
                outbox.settle(&entry.session_path, entry.device.as_deref(), &entry.mark);
            }
            continue;
        }
        if deps.prompt(&tab_id, entry).await == HandOver::Refused {
            return false;
        }
        outbox.handed(entry, &answer.instance);
    }
    true
}

/// One pass over every receiver owed a message (the runtime's sweep).
pub async fn redeliver_sends<D: OwedDeps>(outbox: &SendOutbox, deps: &D) {
    let receivers = {
        let mut state = outbox.state();
        state.trim();
        let mut seen = HashSet::new();
        let mut receivers = Vec::new();
        for (_, entry) in &state.entries {
            if seen.insert((&entry.session_path, &entry.device)) {
                receivers.push((
                    receiver_key(&entry.session_path, entry.device.as_deref()),
                    entry.session_path.clone(),
                    entry.device.clone(),
                ));
            }
        }
        receivers
    };
    for (key, session_path, device) in receivers {
        outbox
            .lane(
                &key,
                deliver_owed(outbox, deps, &session_path, device.as_deref()),
            )
            .await;
    }
}
