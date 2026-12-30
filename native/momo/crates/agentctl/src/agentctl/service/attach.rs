//! What a message, a report or an answer carries besides text (`journal/attachments.rs` owns the records and the store).
//!
//! The caller's own omp reads each attachment (`agent_control_attachment`), so a caller on a paired host hands over its
//! own computer's bytes. Pictures go inline; any other file lands on the RECEIVER's computer through main's upload
//! store (`land`, a host ask, this computer's or a paired host's) and the text names its path there. Everything is read
//! and landed before anything is numbered, kept or sent: a failure leaves nothing behind.
//!
//! Replay fails closed: a stored message or report that names an attachment is delivered with it or not at all. A
//! damaged record, bytes the store no longer holds and an expired upload that cannot land again are a `Problem`: the
//! entry stays queued and retried, and the sender is told once per cause.
//!
//! A folder or a file over `ATTACHMENT_MAX_BYTES` never passes through here. The pool hands it over (`pool/attachments.rs`, `folders`) before the message is
//! prepared, and only one that is whole on the receiver's computer is named. Its copy stays there for good, so a
//! message delivered again checks that it is still there and never reads the source again.

use crate::relock::Relock;
use std::sync::Arc;

use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};

use super::AgentControl;
use super::fail::{Fail, R, fail};
use super::host::{Deadline, Host, expecting, for_session};
use super::js::one_line;
use super::text::saved_id_of_path;
use super::types::{Attachment, ControlTab, RpcResponse};
use crate::agentctl::journal::attachments::{
    ATTACHMENT_MAX_BYTES, AttachedSet, AttachmentRef, FOLDER_TYPE, Folder, Inline, LandedFile,
    Problem, Resolved, dedupe_by_sha, image_block, move_paths, plan, sha256_hex, shas_sig,
};
use crate::agentctl::journal::mail_outbox::OutboxMail;
use crate::agentctl::journal::send_outbox::OutboxSend;
use crate::agentctl::rules::mail::{
    Mail, MailDelivery, MailKind, delivery_for, mail_details, mail_text,
};

/// A caller's omp reads one attachment (a file of up to 10 MiB, base64) within this.
const ATTACHMENT_READ_MS: u64 = 60_000;

/// A file put on the receiver's computer: its path there, or why not.
#[derive(Debug, Clone, PartialEq)]
pub enum Landing {
    Landed(String),
    Failed { error: String, code: Option<String> },
}

/// What goes to one session: the pictures that go inline, and what was landed.
pub(super) struct Carried {
    pub inline: Vec<Resolved>,
    pub set: AttachedSet,
    pub count: usize,
}

/// What a call names, read or found where its caller's omp runs.
#[derive(Clone, Default)]
pub(super) struct Outgoing {
    pub files: Vec<Resolved>,
    /// Folders and large files still on the caller's computer.
    pub paths: Vec<String>,
    /// The same folders where the receiver reads them (`AgentControl::hand_folders`).
    pub folders: Vec<LandedFile>,
    /// The names that stayed with the sender: for its own receipt only.
    pub note: Option<String>,
}

impl Outgoing {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.paths.is_empty()
    }

    /// What was asked for, in the order that names a report.
    pub fn refs(&self) -> impl Iterator<Item = &AttachmentRef> {
        let folders = self.folders.iter().map(|folder| &folder.file);
        self.files.iter().map(|item| &item.file).chain(folders)
    }

    pub fn sig(&self) -> String {
        shas_sig(self.refs().map(|file| file.sha256.as_str()))
    }
}

/// `folders` as the pool answers it (`pool/attachments.rs`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct HandedOver {
    ok: bool,
    copied: bool,
    folders: Vec<HandedFolder>,
    bytes: u64,
    left_out: Option<String>,
    note: Option<String>,
    error: String,
}

#[derive(Deserialize)]
struct HandedFolder {
    name: String,
    path: String,
    sha256: String,
    #[serde(default)]
    file: bool,
}

/// A note that carries an answer's attachments ahead of the answer.
pub(super) struct Companion {
    pub content: Value,
    pub details: Value,
    pub delivery: MailDelivery,
    /// Names this answer's step on the target's computer: a resend of it appends nothing twice.
    pub request_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    name: String,
    mime_type: String,
    data_base64: String,
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

fn failure_text(error: Option<&str>) -> String {
    error.unwrap_or("no reason given").to_owned()
}

impl Host {
    /// The pictures a stored message carries, as stock `images`; one whose bytes are gone is a `Problem`.
    pub(super) async fn stored_images_p(
        &self,
        set: Option<&AttachedSet>,
    ) -> Result<Vec<Value>, Problem> {
        let mut blocks = Vec::new();
        for image in set.iter().flat_map(|set| set.images.iter()) {
            let Some(bytes) = self.attachments.get(&image.sha256).await else {
                return Err(Problem(format!(
                    "the picture {} is no longer held by Momo",
                    image.name
                )));
            };
            blocks.push(image_block(image, &bytes));
        }
        Ok(blocks)
    }

    pub(super) async fn stored_images(&self, set: Option<&AttachedSet>) -> R<Vec<Value>> {
        self.stored_images_p(set)
            .await
            .map_err(|problem| Fail::other(problem.0))
    }

    /// `land(tabId, name, bytes)`: put a file on the computer `tab_id`'s session runs on, where its omp reads it by path.
    pub async fn land(&self, tab_id: &str, name: &str, bytes: &[u8]) -> Landing {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        let answer: R<Value> = self
            .ask(
                "land",
                expecting(
                    tab_id,
                    json!({ "tabId": tab_id, "name": name, "dataBase64": data }),
                ),
            )
            .await;
        match answer {
            Ok(answer) => match answer.get("path").and_then(Value::as_str) {
                Some(path) if answer.get("ok").and_then(Value::as_bool) == Some(true) => {
                    Landing::Landed(path.to_owned())
                }
                _ => Landing::Failed {
                    error: answer
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("The upload failed")
                        .to_owned(),
                    code: answer
                        .get("code")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                },
            },
            Err(error) => Landing::Failed {
                error: error.message(),
                code: None,
            },
        }
    }

    /// A stored message delivered again after its files' upload lifetime: each file whose path may be gone is landed
    /// again from the store. Returns the files as they stand, the path changes, and whether any file moved.
    pub(super) async fn rehome(
        &self,
        tab_id: &str,
        files: &[LandedFile],
    ) -> Result<(Vec<LandedFile>, Vec<(String, String)>, bool), Problem> {
        let now = (self.clock)();
        let mut moved = Vec::new();
        let mut out = Vec::new();
        let mut changed = false;
        for file in files {
            if let Some(folder) = &file.folder {
                self.folder_held(tab_id, file, folder).await?;
            }
            if file.fresh(now) {
                out.push(file.clone());
                continue;
            }
            let name = &file.file.name;
            let Some(bytes) = self.attachments.get(&file.file.sha256).await else {
                return Err(Problem(format!(
                    "{name} was put on that computer long ago and its upload is gone, and Momo no longer holds its bytes to put it there again"
                )));
            };
            let path = match self.land(tab_id, name, &bytes).await {
                Landing::Landed(path) => path,
                Landing::Failed { error, .. } => {
                    return Err(Problem(format!(
                        "{name} was put on that computer long ago and its upload is gone, and putting it there again failed ({})",
                        if error.is_empty() {
                            "no reason given"
                        } else {
                            &error
                        }
                    )));
                }
            };
            if path != file.path {
                moved.push((file.path.clone(), path.clone()));
            }
            changed = true;
            out.push(LandedFile {
                file: file.file.clone(),
                path,
                landed_at: now,
                folder: None,
            });
        }
        Ok((out, moved, changed))
    }

    /// A folder is handed over once. A message that names it goes out again only while it is still there.
    async fn folder_held(
        &self,
        tab_id: &str,
        file: &LandedFile,
        folder: &Folder,
    ) -> Result<(), Problem> {
        #[derive(Deserialize)]
        struct Held {
            held: bool,
        }
        let args = json!({"tabId":tab_id,"path":file.path,"copied":folder.copied,
            "file":file.file.mime_type != FOLDER_TYPE});
        let name = &file.file.name;
        match self.ask("folderHeld", expecting(tab_id, args)).await {
            Ok(Held { held: true }) => Ok(()),
            Ok(Held { held: false }) => Err(Problem(format!(
                "{name} is no longer where it was put for that session"
            ))),
            Err(error) => Err(Problem(format!(
                "whether {name} is still on that session's computer could not be checked ({})",
                one_line(&error.message(), 200)
            ))),
        }
    }

    /// A note into the session `key` names (its file, or its tab id when it has none, on `device`) that something it
    /// sent did not arrive; it wakes that session. False when no open session holds it or its omp took no note.
    pub(super) async fn tell_sender(
        &self,
        key: &str,
        device: Option<&str>,
        text: &str,
        id: &str,
    ) -> bool {
        let tab = {
            let state = self.state();
            let device = device.filter(|device| !device.is_empty());
            state
                .tabs
                .iter()
                .find(|tab| {
                    tab.session_path.as_deref() == Some(key)
                        && tab.device.as_deref().filter(|d| !d.is_empty()) == device
                })
                .or_else(|| state.tabs.iter().find(|tab| tab.tab_id == key))
                .map(|tab| tab.tab_id.clone())
        };
        let Some(tab) = tab else { return false };
        let mail = Mail::new(
            id,
            "momo",
            "Momo",
            &tab,
            MailKind::Note,
            text,
            (self.clock)(),
        );
        let delivery = MailDelivery {
            trigger_turn: true,
            aside: true,
        };
        self.send_mail(&tab, &mail_text(&mail), &mail_details(&mail), delivery)
            .await
            .is_ok()
    }

    /// Tell a sender what did not arrive, once per `told_key`; not remembered while the note itself could not be
    /// delivered, so the next pass tries again.
    pub(super) async fn trouble(
        &self,
        key: &str,
        device: Option<&str>,
        told_key: &str,
        text: &str,
    ) {
        let known = self.troubled.relock().contains(told_key);
        if known {
            return;
        }
        if self.tell_sender(key, device, text, told_key).await {
            self.troubled.relock().insert(told_key.to_owned());
        }
    }

    /// A report an omp lost, delivered again to the omp that holds the session now: its files land again once their
    /// uploads may be gone. Never delivered without what it promised: a `Problem` keeps it queued and tells the sender.
    pub(super) async fn prepare_redelivery(
        &self,
        tab_id: &str,
        mail: &mut OutboxMail,
    ) -> Option<Vec<Value>> {
        match self.redelivery_images(tab_id, mail).await {
            Ok(images) => Some(images),
            Err(problem) => {
                if let Some(from) = &mail.from {
                    let kind = mail
                        .details
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("report");
                    self.trouble(
                        from,
                        mail.from_device.as_deref(),
                        &format!("attach-{}-{}", mail.id, problem.0),
                        &format!(
                            "A report you sent ({kind}) was NOT delivered: {}. It stays queued and Momo tries again; if the attachment cannot come back, report again with the attachment.",
                            problem.0
                        ),
                    )
                    .await;
                }
                None
            }
        }
    }

    async fn redelivery_images(
        &self,
        tab_id: &str,
        mail: &mut OutboxMail,
    ) -> Result<Vec<Value>, Problem> {
        if mail.attachments_corrupt {
            return Err(Problem(
                "the record of what it carried is damaged, so which attachments it had is lost"
                    .into(),
            ));
        }
        if let Some(set) = mail
            .attachments
            .as_ref()
            .filter(|set| !set.files.is_empty())
            && !self
                .outbox()
                .is_some_and(|outbox| outbox.confirmed_done(mail))
        {
            let (files, _, changed) = self.rehome(tab_id, &set.files).await?;
            if changed {
                let now = (self.clock)();
                for file in &files {
                    self.landed
                        .set(mail.device.as_deref(), &file.file.sha256, &file.path, now);
                }
                let renewed = AttachedSet {
                    images: set.images.clone(),
                    files,
                };
                if !mail.refresh_uploads(&renewed) {
                    return Err(Problem(
                        "the stored report does not match its attachment list".into(),
                    ));
                }
                if let Some(outbox) = self.outbox() {
                    outbox.relanded(&mail.id, &mail.content, &mail.details, &renewed);
                }
            }
        }
        self.stored_images_p(mail.attachments.as_ref()).await
    }

    /// The answer's one step on the target's computer (`agent_control_answer`): its attachments' note, then the answer.
    pub(super) async fn answer_with_companion(
        &self,
        tab_id: &str,
        what: Value,
        companion: &Companion,
        bot_id: Option<&str>,
    ) -> R<()> {
        let mut command = json!({
            "type": "agent_control_answer",
            "companion": {
                "content": companion.content,
                "details": companion.details,
                "delivery": companion.delivery.to_json(),
            },
            "requestId": companion.request_id,
        });
        if let (Value::Object(into), Value::Object(from)) = (&mut command, what) {
            into.extend(from);
        }
        let lost = || {
            Fail::Tool(
                "The answer may or may not have arrived: its session did not say. Check it with momo_session_result; sending the same answer again is safe (its attachments are never added twice, and an answer to a question no longer open is refused).".into(),
            )
        };
        match self
            .ask::<RpcResponse>(
                "command",
                json!({
                    "tabId": tab_id, "command": command, "timeoutMs": 60_000, "answerBot": bot_id
                }),
            )
            .await
        {
            Ok(response) if response.success => Ok(()),
            Ok(response) if response.unanswered() => Err(lost()),
            Ok(response) => Err(Fail::Tool(format!(
                "Not answered: {}",
                failure_text(response.error.as_deref())
            ))),
            Err(error) if error.unanswered() => Err(lost()),
            Err(error) => Err(error),
        }
    }
}

impl AgentControl {
    /// Every attachment of a call, read where the caller's omp runs, the same bytes once. A folder is only found there:
    /// `hand_folders` brings it to the receiver. One that cannot be read (missing, over `ATTACHMENT_MAX_BYTES`, no such
    /// picture) refuses the whole call: nothing is delivered partially.
    pub(super) async fn resolve_attachments(
        &self,
        caller: &ControlTab,
        list: Option<&[Attachment]>,
    ) -> R<Outgoing> {
        let Some(list) = list.filter(|list| !list.is_empty()) else {
            return Ok(Outgoing::default());
        };
        if self
            .host
            .state()
            .outside_callers
            .contains_key(&caller.tab_id)
        {
            return fail(
                "A caller outside Momo (the control socket, the momo CLI) carries no attachments: it has no session whose omp could read them. Put the file on the receiving computer yourself and name its path in the message.",
            );
        }
        let mut read = Vec::new();
        let mut paths: Vec<String> = Vec::new();
        for (index, item) in list.iter().enumerate() {
            let what = format!(
                "attachment {} ({})",
                index + 1,
                match (&item.path, item.image) {
                    (Some(path), _) => path.clone(),
                    (None, Some(image)) => format!("image {image}"),
                    (None, None) => "image undefined".to_owned(),
                }
            );
            let command = match (&item.path, item.image) {
                (Some(path), _) => json!({ "type": "agent_control_attachment", "path": path }),
                (None, image) => json!({ "type": "agent_control_attachment", "image": image }),
            };
            let response = self
                .host
                .command(&caller.tab_id, &command, Deadline::Ms(ATTACHMENT_READ_MS))
                .await
                .unwrap_or_else(|error| RpcResponse::refused(error.message()));
            let wire = response
                .success
                .then(|| response.data.clone())
                .flatten()
                .and_then(|data| serde_json::from_value::<Wire>(data).ok())
                .filter(|wire| {
                    (1..=1000).contains(&units(&wire.name))
                        && (1..=200).contains(&units(&wire.mime_type))
                });
            let Some(wire) = wire else {
                let why = if response.success {
                    "its omp answered no file".to_owned()
                } else {
                    failure_text(response.error.as_deref())
                };
                // Both readers say so of a folder and of a file over their cap. The pool hands both over.
                let why = match &item.path {
                    Some(path)
                        if ["not a file", "Not a regular file", "attachment is at most"]
                            .iter()
                            .any(|refusal| why.contains(refusal)) =>
                    {
                        match self.folder_refused(caller, path).await? {
                            None => {
                                if !paths.contains(path) {
                                    paths.push(path.clone());
                                }
                                continue;
                            }
                            Some(refused) => refused,
                        }
                    }
                    _ => why,
                };
                return fail(format!(
                    "Not sent: {what} could not be read: {}. Nothing was delivered.",
                    one_line(&why, 300)
                ));
            };
            let over = format!(
                "Not sent: {what} is over {} MiB, the most one attachment may be. Nothing was delivered.",
                ATTACHMENT_MAX_BYTES / (1024 * 1024)
            );
            if wire.data_base64.len() > ATTACHMENT_MAX_BYTES.div_ceil(3) * 4 + 4 {
                return fail(over);
            }
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&wire.data_base64)
            else {
                return fail(format!(
                    "Not sent: {what} could not be read: its omp answered no file. Nothing was delivered."
                ));
            };
            if bytes.len() > ATTACHMENT_MAX_BYTES {
                return fail(over);
            }
            let name: String = wire
                .name
                .chars()
                .map(|c| {
                    if matches!(c, '\\' | '/' | '\0') {
                        '_'
                    } else {
                        c
                    }
                })
                .take(200)
                .collect();
            read.push(Resolved {
                file: AttachmentRef {
                    sha256: sha256_hex(&bytes),
                    name: if name.is_empty() {
                        "attachment".to_owned()
                    } else {
                        name
                    },
                    mime_type: wire.mime_type,
                    size: bytes.len() as u64,
                },
                bytes: Arc::new(bytes),
            });
        }
        Ok(Outgoing {
            files: dedupe_by_sha(read),
            paths,
            ..Outgoing::default()
        })
    }

    /// Why the calling session may not hand over this folder; None when it may.
    async fn folder_refused(&self, caller: &ControlTab, path: &str) -> R<Option<String>> {
        let checked: HandedOver = self
            .host
            .ask(
                "folderCheck",
                json!({"callerTabId":caller.tab_id,"callerExpected":caller.pin(),"path":path}),
            )
            .await?;
        Ok((!checked.ok).then_some(checked.error))
    }

    /// Bring the folders of a call to the computer of `target`'s session, whole, before anything names them. Nothing is
    /// kept or sent when this fails, and the same call goes on from what already arrived.
    pub(super) async fn hand_folders(
        &self,
        caller: &ControlTab,
        target: &ControlTab,
        outgoing: &mut Outgoing,
    ) -> R<()> {
        if outgoing.paths.is_empty() {
            return Ok(());
        }
        let handed: HandedOver = self
            .host
            .ask(
                "folders",
                json!({
                    "callerTabId": caller.tab_id, "callerExpected": caller.pin(),
                    "tabId": target.tab_id, "expected": target.pin(), "paths": outgoing.paths,
                }),
            )
            .await?;
        let note = handed.note.filter(|note| !note.is_empty());
        if !handed.ok || handed.folders.is_empty() {
            return fail(format!(
                "Not sent: the attachment ({}) was not handed over: {}. Nothing was delivered.{}",
                one_line(&outgoing.paths.join(", "), 300),
                handed.error,
                note.map(|note| format!("\n{note}")).unwrap_or_default()
            ));
        }
        let now = self.now();
        // One count for the whole selection, so it is said once.
        let mut left_out = handed.left_out;
        outgoing.folders = handed
            .folders
            .into_iter()
            .map(|folder| LandedFile {
                file: AttachmentRef {
                    sha256: folder.sha256,
                    name: folder.name,
                    mime_type: if folder.file {
                        "application/octet-stream"
                    } else {
                        FOLDER_TYPE
                    }
                    .to_owned(),
                    size: handed.bytes,
                },
                path: folder.path,
                landed_at: now,
                folder: Some(Folder {
                    copied: handed.copied,
                    left_out: left_out.take(),
                }),
            })
            .collect();
        outgoing.note = note;
        Ok(())
    }

    /// What goes to `tab_id`'s session: the pictures that go inline, and the other files landed on its computer (a path
    /// landed there today for the same bytes is reused). `remember` keeps every byte in the store, so an outbox entry
    /// can deliver it again after a relaunch.
    pub(super) async fn carry(
        &self,
        tab_id: &str,
        device: Option<&str>,
        outgoing: Outgoing,
        inline: Inline,
        remember: bool,
    ) -> R<Carried> {
        let (images, to_land) = plan(outgoing.files, inline);
        let mut files = Vec::new();
        for file in &to_land {
            if let Some((path, at)) = self.host.landed.get(device, &file.file.sha256, self.now()) {
                files.push(LandedFile {
                    file: file.file.clone(),
                    path,
                    landed_at: at,
                    folder: None,
                });
                continue;
            }
            let path = self.land_one(tab_id, file).await?;
            let now = self.now();
            self.host.landed.set(device, &file.file.sha256, &path, now);
            files.push(LandedFile {
                file: file.file.clone(),
                path,
                landed_at: now,
                folder: None,
            });
        }
        files.extend(outgoing.folders);
        if remember {
            for item in images.iter().chain(to_land.iter()) {
                if let Err(error) = self.host.attachments.put(item.bytes.clone()).await {
                    return fail(format!(
                        "Not sent: {} could not be kept by Momo ({}). Nothing was delivered.",
                        item.file.name,
                        one_line(&error, 200)
                    ));
                }
            }
        }
        let set = AttachedSet {
            images: images.iter().map(|item| item.file.clone()).collect(),
            files,
        };
        let count = set.count();
        Ok(Carried {
            inline: images,
            set,
            count,
        })
    }

    async fn land_one(&self, tab_id: &str, file: &Resolved) -> R<String> {
        match self.host.land(tab_id, &file.file.name, &file.bytes).await {
            Landing::Landed(path) => Ok(path),
            Landing::Failed { error, code } => {
                let why = match code.as_deref() {
                    Some("file_too_large") => {
                        "it is more than that computer takes as one file".to_owned()
                    }
                    Some("upload_refused") => {
                        "that computer refused it: too many files are arriving there at once"
                            .to_owned()
                    }
                    Some("disk_full") => "that computer is out of disk space".to_owned(),
                    Some("unsupported") => {
                        "Momo on that computer is too old to take attached files".to_owned()
                    }
                    _ => one_line(
                        if error.is_empty() {
                            "no reason given"
                        } else {
                            &error
                        },
                        200,
                    ),
                };
                fail(format!(
                    "Not sent: {} could not be put on that session's computer ({why}). Nothing was delivered.",
                    file.file.name
                ))
            }
        }
    }

    /// The prompt an owed message is handed over as, with its pictures: `Err` when it cannot go with what it
    /// promised (the sender is told once, the entry stays queued).
    pub(super) async fn owed_command(&self, tab_id: &str, entry: &OutboxSend) -> Result<Value, ()> {
        match self.owed_prompt(tab_id, entry).await {
            Ok(command) => Ok(command),
            Err(problem) => {
                self.host
                    .trouble(
                        &entry.from,
                        entry.from_device.as_deref(),
                        &format!("attach-{}-{}", entry.mark, problem.0),
                        &format!(
                            "A message you sent ({}) was NOT delivered to {}: {}. It stays queued and Momo tries again; if the attachment cannot come back, send the message again with the attachment.",
                            entry.mark,
                            saved_id_of_path(Some(&entry.session_path))
                                .unwrap_or_else(|| "its session".to_owned()),
                            problem.0
                        ),
                    )
                    .await;
                Err(())
            }
        }
    }

    async fn owed_prompt(&self, tab_id: &str, entry: &OutboxSend) -> Result<Value, Problem> {
        if entry.attachments_corrupt {
            return Err(Problem(
                "the record of what it carried is damaged, so which attachments it had is lost"
                    .into(),
            ));
        }
        let mut message = entry.message.clone();
        let mut attached = entry.attachments.clone();
        if let Some(set) = entry
            .attachments
            .as_ref()
            .filter(|set| !set.files.is_empty())
        {
            let (files, moved, changed) = self.host.rehome(tab_id, &set.files).await?;
            if changed {
                let now = self.now();
                for file in &files {
                    self.host.landed.set(
                        entry.device.as_deref(),
                        &file.file.sha256,
                        &file.path,
                        now,
                    );
                }
                let renewed = AttachedSet {
                    images: set.images.clone(),
                    files,
                };
                message = move_paths(&message, &moved);
                if let Some(outbox) = &self.send_outbox {
                    outbox.relanded(entry, &message, &renewed);
                }
                attached = Some(renewed);
            }
        }
        let images = self.host.stored_images_p(attached.as_ref()).await?;
        let card_open = self
            .host
            .state()
            .tabs
            .iter()
            .any(|tab| tab.tab_id == tab_id && !tab.asks.is_empty());
        let mut command = json!({
            "type": "prompt",
            "message": message,
            "streamingBehavior": super::messages::plain_behavior(card_open),
        });
        if !images.is_empty() {
            command["images"] = Value::Array(images);
        }
        Ok(command)
    }

    /// What an answer attaches goes first, as a note into the answered session (the way a report's attachments do:
    /// pictures inline, files landed and their paths named), carried by the answer's own step on the session's computer.
    pub(super) async fn companion(
        &self,
        caller: &ControlTab,
        target: &ControlTab,
        about: &str,
        ask_id: &str,
        resolved: Outgoing,
    ) -> R<Option<Companion>> {
        if resolved.is_empty() {
            return Ok(None);
        }
        let sig = resolved.sig();
        let carried = for_session(
            target.pin(),
            self.carry(
                &target.tab_id,
                target.device.as_deref(),
                resolved,
                Inline::Report,
                true,
            ),
        )
        .await?;
        let joined = [
            caller.session_path.as_deref().unwrap_or(&caller.tab_id),
            target.session_path.as_deref().unwrap_or(&target.tab_id),
            about,
            // The question or plan it is about: the same title and files for another ask, or for a revised plan,
            // is another step with its own note (the bridge drops a repeated note id).
            ask_id,
            sig.as_str(),
        ]
        .join("\u{0}");
        let id = format!("answer-{}", &sha256_hex(joined.as_bytes())[..24]);
        let mut mail = Mail::new(
            &id,
            &caller.tab_id,
            &caller.title,
            &target.tab_id,
            MailKind::Note,
            &format!(
                "What goes with my answer to \"{}\" (the answer follows):",
                one_line(about, 100)
            ),
            self.now(),
        );
        mail.attachments = Some(carried.set.clone());
        let mut blocks = vec![json!({ "type": "text", "text": mail_text(&mail) })];
        for item in &carried.inline {
            blocks.push(image_block(&item.file, &item.bytes));
        }
        Ok(Some(Companion {
            content: if carried.inline.is_empty() {
                json!(mail_text(&mail))
            } else {
                Value::Array(blocks)
            },
            details: mail_details(&mail),
            delivery: delivery_for(MailKind::Note),
            request_id: format!("{id}|{ask_id}"),
        }))
    }

    /// Keep pending deliveries and the full reports still referenced after delivery.
    pub fn sweep_attachments(&self) -> usize {
        let mut keep = self
            .send_outbox
            .as_ref()
            .map(|outbox| outbox.attachment_shas())
            .unwrap_or_default();
        if let Some(outbox) = self.host.outbox() {
            keep.extend(outbox.attachment_shas());
        }
        let Ok(reports) = self.items().open_report_keys() else {
            // Retry on the next pass if we cannot establish ownership.
            return 0;
        };
        self.host.attachments.sweep_with_reports(&keep, &reports)
    }
}

#[cfg(test)]
#[path = "attach_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "attach_folder_tests.rs"]
mod folder_tests;
