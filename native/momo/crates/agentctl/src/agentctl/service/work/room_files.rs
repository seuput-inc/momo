//! The files of a group's posts (control-tools.md › Bots, items and rooms › Groups and rooms).
//!
//! - The page uploads a file when the owner attaches it, as the composer does (`web/uploads.rs`), and the post names it.
//!   Only a finished upload of the device that posts is taken; it moves to the room's own folder (`journal/rooms.rs`),
//!   since a post outlives an upload.
//! - A member of this computer hears of a file by its path, and its question carries the pictures and moments of videos
//!   made ready for its model (`roomMedia`, the core's `pool/turn_media.rs`), as a message in its chat would.
//! - A paired host's member gets the files first (`roomFile`, part by part, through the same check as its question),
//!   into this computer's folder of the host's upload store. The question then names them there, and the host makes the
//!   pictures ready. A file that does not get there fails the question with why: it never goes without.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::room_runs::{RoomAsk, asked_by};
use super::rooms::{Member, refuse};
use crate::agentctl::journal::attachments::{AttachedSet, AttachmentRef, sha256_hex};
use crate::agentctl::journal::rooms::{FILES_MAX, MemberFiles, RoomFile, RoomRecord};
use momo_remote::remote::upload_parts;
use momo_remote::web::uploads;

pub(super) const WAIT_FOR_ROSTER: &str = "room_wait_for_roster";

/// The owning computer's live projection of one open question. Only the
/// addressed member is marked as local, as in the paired group feed.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRoute {
    ask: RoomAsk,
    yours: String,
    author: String,
    origin: Option<String>,
}

/// One part of a file on its way to a paired host. A slow link answers it well within the request's minute.
const PART: u64 = 2 * 1024 * 1024;
/// The sender's side of `upload_parts`' key: no window or link has it.
const OWNER: u64 = u64::MAX;

/// What a question carries for its member's model.
#[derive(Default)]
pub(super) struct RoomMedia {
    pub set: Option<AttachedSet>,
    /// Which picture shows which file.
    pub note: String,
}

#[derive(Deserialize)]
struct Made {
    images: Vec<MadeImage>,
    note: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MadeImage {
    name: String,
    mime_type: String,
    data: String,
}

fn amount(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    if (bytes as f64) < MIB {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / MIB)
    }
}

/// A file as a line of the room: where the reader finds it (`path`), or that it is not on the reader's computer.
pub(super) fn file_line(file: &RoomFile, path: Option<&str>) -> String {
    let facts = format!("{}, {}", file.mime_type, amount(file.size));
    match path {
        Some(path) => format!("[Attached file: \"{path}\" ({facts})]"),
        None => format!(
            "[Attached file: {} ({facts}), not on your computer]",
            file.name
        ),
    }
}

/// Append paths only to the selected member's mail. Room history and earlier
/// context are shared with other members and must never include these paths.
pub(super) fn member_file_lines(
    paths: &[String],
    omitted: momo_remote::remote::attachments::Omissions,
) -> String {
    let mut lines = String::new();
    for path in paths {
        lines.push_str(&format!("\n[Attached path: {}]", json!(path)));
    }
    if !omitted.is_empty() {
        lines.push_str(&format!("\nLeft out by the sender: {}", omitted.summary()));
    }
    lines
}

impl MemberFiles {
    pub(super) fn copied(&self) -> bool {
        self.owner
            .as_ref()
            .map_or(self.sender.is_some(), |owner| owner.copied)
    }

    pub(super) fn valid_paths(&self) -> bool {
        (1..=FILES_MAX).contains(&self.paths.len())
            && self
                .paths
                .iter()
                .all(|path| Path::new(path).is_absolute() && !path.contains(char::is_control))
    }
}

impl AgentControl {
    pub(super) fn folder_route(
        &self,
        room: &RoomRecord,
        seq: u64,
        ask: &RoomAsk,
        device: &str,
    ) -> R<Value> {
        let Some(post) = room.messages.iter().find(|p| p.seq == seq) else {
            return fail("That group question is gone.");
        };
        let Some(turn) = post
            .turns
            .iter()
            .find(|t| RoomAsk::new(&room.id, seq, t) == *ask && t.open())
        else {
            return fail("That group question is no longer open.");
        };
        let Some(member) = self
            .room_members_of(room)
            .into_iter()
            .find(|m| m.id == turn.bot && m.device.as_deref() == Some(device))
        else {
            return fail("The group attachment recipient changed.");
        };
        let Some(files) = self.member_files_for(room, seq, &member)? else {
            return fail("That group question has no attachments.");
        };
        let across = self.across();
        let current = |host: &str, bot: &str| -> R<()> {
            let Some(rows) = across.copies.current_bots(host) else {
                return refuse(WAIT_FOR_ROSTER, "Waiting for the group's current members.");
            };
            if !rows.iter().any(|(id, _)| *id == bot) {
                return fail("The group attachment member changed.");
            }
            Ok(())
        };
        current(device, &member.id)?;
        if post.author != "owner"
            && let Some(origin) = &files.sender
        {
            current(origin, &post.author)?;
        }
        Ok(json!(FolderRoute {
            ask: ask.clone(),
            yours: member.id,
            author: post.author.clone(),
            origin: files.sender.clone().filter(|source| source != device)
        }))
    }

    /// Ask the actual owner before sending anything. This action cannot post, charge
    /// a question or open a chat, including when an older host does not know it.
    pub(super) fn room_attachment_check(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let field = |key: &str| {
            request[key]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 512 && !s.contains(char::is_control))
        };
        let (Some(room), Some(bot), Some(id)) = (field("room"), field("bot"), field("id")) else {
            return fail("A group attachment needs the group, bot and request ids.");
        };
        self.room_writable(room)?;
        let mut answer = json!({"room":room,"bot":bot,"id":id,"kind":request["kind"],"ready":true});
        match field("kind") {
            Some("post") => {
                let Some(record) = self.rooms().find(room).filter(|r| r.id == room).cloned() else {
                    return fail("That group is gone.");
                };
                let members = self.room_members_of(&record);
                if !members
                    .iter()
                    .any(|m| m.id == bot && m.device.as_deref() == Some(device) && !m.offline)
                    || !self
                        .across()
                        .copies
                        .current_bots(device)
                        .is_some_and(|rows| rows.iter().any(|(member, _)| *member == bot))
                {
                    return fail("That bot is not in the group on this computer.");
                }
                let Some(key) = field("request") else {
                    return fail("Missing group attachment request.");
                };
                if let Some(post) = record.messages.iter().find(|p| p.id == id) {
                    if post.author != bot
                        || !post.member_files.as_ref().is_some_and(|files| {
                            files.sender.as_deref() == Some(device)
                                && files.request == key
                                && (request["action"] != "roomAttachmentPost"
                                    || (field("receipt").is_some()
                                        && files.receipt.as_deref() == field("receipt")
                                        && request["omitted"] == json!(files.omitted)))
                        })
                    {
                        return fail("That attachment request already belongs to another post.");
                    }
                    answer["posted"] = json!(true);
                } else if request.get("mailId").is_some() {
                    let seq = field("mailId").and_then(|mail| asked_by(&record, bot, mail));
                    if !record.messages.iter().any(|post| {
                        Some(post.seq) == seq
                            && post.turns.iter().any(|turn| {
                                turn.bot == bot && (turn.open() || turn.state == "replied")
                            })
                    }) {
                        return fail("That question is no longer accepting attachments.");
                    }
                } else if field("said") != Some("unasked") {
                    return fail(
                        "The attachment sender must belong to this question or post independently.",
                    );
                }
                // Compare again after transfer. A rename, new host or a changed leader
                // could otherwise retarget mentions or the automatic report.
                answer["roster"] = json!(super::rooms::version((
                    &record.members,
                    &record.reply_mode,
                    members
                )));
            }
            Some("ask") => {
                let recipient = self.bot_named(bot)?;
                if recipient.id != bot || recipient.moving.is_some() {
                    return fail("The group attachment recipient changed.");
                }
                Self::takes_messages(&recipient, Some(device), Some(device_name))?;
                let Some(author) = field("author").filter(|a| *a != bot) else {
                    return fail("Missing group attachment author.");
                };
                let route = if request["folderRoute"].is_null() {
                    None
                } else {
                    let route: FolderRoute = serde_json::from_value(request["folderRoute"].clone())
                        .map_err(|_| Fail::other("Invalid group question route."))?;
                    if route.yours != bot
                        || route.author != author
                        || !route.ask.matches_destination(room, bot, id)
                        || route
                            .origin
                            .as_ref()
                            .is_some_and(|s| s.trim().is_empty() || s.contains(char::is_control))
                    {
                        return fail("The group attachment route changed.");
                    }
                    Some(route)
                };
                let across = self.across();
                if across
                    .asked_by(bot, room)
                    .is_some_and(|owner| owner != device)
                {
                    return fail("That question belongs to another computer.");
                }
                let mut origin = route.as_ref().and_then(|r| r.origin.clone());
                if across.copies.host(device).is_some() {
                    if across.copies.current_bots(device).is_none() {
                        return refuse(
                            WAIT_FOR_ROSTER,
                            "The group's computer has not confirmed its current members.",
                        );
                    }
                    let Some((_, _, group)) = across
                        .copies
                        .rooms_of(bot)
                        .find(|(host, _, r)| *host == device && r["id"] == room)
                    else {
                        return fail("The sending computer does not host this bot's group.");
                    };
                    if author != "owner" {
                        let Some(sender) = group["roster"]
                            .as_array()
                            .and_then(|rows| rows.iter().find(|m| m["id"] == author))
                        else {
                            return fail("The attachment author is not in this group.");
                        };
                        let mapped = sender["device"].as_str().filter(|source| *source != device);
                        if route.is_some() && mapped != origin.as_deref() {
                            return fail("The group attachment author changed computers.");
                        }
                        origin = mapped.map(str::to_owned);
                    }
                } else {
                    // Without a reverse subscription the authenticated owner supplies
                    // the live turn. A remembered question alone cannot authorize it.
                    if route.is_none() {
                        return fail("Missing group membership for this question.");
                    }
                    drop(across);
                    self.free_for(Some(device), room, &[bot.to_owned()])?;
                }
                if let Some(origin) = origin {
                    Self::takes_messages(&recipient, Some(&origin), Some("the sending computer"))?;
                }
            }
            _ => return fail("Invalid group attachment destination."),
        }
        Ok(answer)
    }

    /// Check the original local sender's scope again at delivery, including a
    /// recovered mail. A directory replaced by a link must not reach a model.
    pub(super) async fn check_member_folders(&self, author: &str, files: &MemberFiles) -> R<()> {
        if files.sender.is_some() {
            return fail("The group needs a confirmed copy of the remote folders.");
        }
        let sender = self.bot_named(author)?;
        if sender.id != author || sender.moving.is_some() || sender.paused {
            return fail("The group attachment sender changed.");
        }
        for path in &files.paths {
            let checked = momo_remote::remote::attachments::is_folder(
                PathBuf::from(&sender.folder),
                path.clone(),
            )
            .await;
            if !checked.is_ok_and(|actual| actual == Path::new(path)) {
                return fail("A folder is missing or no longer available to the sending bot.");
            }
        }
        Ok(())
    }

    pub(super) fn member_files_for<'a>(
        &self,
        room: &'a RoomRecord,
        seq: u64,
        bot: &Member,
    ) -> R<Option<&'a MemberFiles>> {
        let Some(post) = room.messages.iter().find(|m| m.seq == seq) else {
            return fail("The group no longer has that question.");
        };
        let Some(files) = &post.member_files else {
            return Ok(None);
        };
        self.room_writable(&room.id)?;
        let members = self.room_members_of(room);
        if !files.valid_paths()
            || files.targets.get(&bot.id) != Some(&bot.device)
            || !post
                .turns
                .iter()
                .any(|turn| turn.bot == bot.id && turn.open())
            || !members
                .iter()
                .any(|m| m.id == bot.id && m.device == bot.device)
            || if post.author == "owner" {
                files.owner.is_none()
            } else {
                files.owner.is_some()
                    || !members
                        .iter()
                        .any(|m| m.id == post.author && m.device == files.sender)
            }
        {
            return fail("The group attachment sender or recipient changed.");
        }
        // Only a member's post has a sending bot. An owner's peer still owns the file receipts.
        let sender = files.sender.as_deref().filter(|_| files.owner.is_none());
        if let Some(device) = sender
            && bot.device.is_some()
        {
            self.takes_all(std::slice::from_ref(bot), device, "the sending computer")?;
        }
        if bot.device.is_none() {
            let recipient = self.bot_named(&bot.id)?;
            if recipient.id != bot.id || recipient.moving.is_some() {
                return fail("The group attachment recipient changed.");
            }
            Self::takes_messages(&recipient, sender, Some("the sending computer"))?;
        }
        Ok(Some(files))
    }

    /// The folder of the room files; refused where nothing is kept on disk.
    pub(super) fn room_files(&self) -> R<PathBuf> {
        match self.rooms().files() {
            Some(root) => Ok(root),
            None => fail("This computer keeps no files."),
        }
    }

    /// Where `file` lies on this computer.
    pub(super) fn room_file_path(&self, file: &RoomFile) -> Option<String> {
        let root = self.rooms().files()?;
        Some(file.at(&root)?.to_string_lossy().into_owned())
    }

    /// The files `request` posts (`attachments [{path}]`, uploads of `uploader`), moved to the room's folder.
    pub(super) async fn take_room_files(&self, room: &str, request: &Value) -> R<Vec<RoomFile>> {
        let Some(list) = request["attachments"].as_array().filter(|l| !l.is_empty()) else {
            return Ok(Vec::new());
        };
        let paths: Option<Vec<String>> = list
            .iter()
            .map(|file| file["path"].as_str().map(str::to_owned))
            .collect();
        let uploader = request["uploader"].as_str().filter(|id| !id.is_empty());
        let (Some(paths), Some(uploader)) = (paths, uploader) else {
            return fail("Attach the files again.");
        };
        let root = self.room_files()?;
        let user_data = root.parent().unwrap_or(&root).to_owned();
        let taken = uploads::open(&user_data)
            .move_into(uploader, paths, root.join(room))
            .await;
        let taken = match taken {
            Ok(taken) => taken,
            Err(refused) if refused.status == 404 => {
                return fail("An attached file is no longer there. Attach it again.");
            }
            Err(refused) if uploads::error_code(refused.status) == Some("disk_full") => {
                return fail("There is not enough free disk space for the attached files.");
            }
            Err(_) => return fail("The attached files could not be kept. Try again."),
        };
        let described = tokio::task::spawn_blocking(move || {
            taken
                .into_iter()
                .map(|file| {
                    let relative = Path::new(&file.path).strip_prefix(&root).ok()?;
                    let parts = relative.iter().map(|part| part.to_string_lossy());
                    Some(RoomFile {
                        path: parts.collect::<Vec<_>>().join("/"),
                        mime_type: crate::fs::mime::of_file(&file.path).to_owned(),
                        name: file.name,
                        size: file.size,
                    })
                })
                .collect::<Option<Vec<_>>>()
        });
        match described.await {
            Ok(Some(files)) => Ok(files),
            _ => fail("The attached files could not be kept. Try again."),
        }
    }

    /// The pictures of `paths` (files of a room, or a paired device's uploads) as the chat `chat`'s model takes them.
    /// Nothing here fails a question: its text names every file.
    pub(super) async fn room_media(&self, paths: &[String], chat: &str) -> RoomMedia {
        if paths.is_empty() {
            return RoomMedia::default();
        }
        let tab = self.chat_tab(chat).map(|tab| tab.tab_id);
        let asked = json!({ "tabId": tab, "files": paths });
        let made: Made = match self.host.ask("roomMedia", asked).await {
            Ok(made) => made,
            Err(error) => {
                eprintln!("[rooms] files go by their paths only: {}", error.message());
                return RoomMedia::default();
            }
        };
        let mut images = Vec::new();
        for image in made.images {
            let Ok(bytes) = STANDARD.decode(&image.data) else {
                return RoomMedia::default();
            };
            let (size, bytes) = (bytes.len() as u64, Arc::new(bytes));
            let sha256 = sha256_hex(&bytes);
            if let Err(error) = self.host.attachments.put(bytes).await {
                // The note counts the pictures, so they go together or not at all.
                eprintln!("[rooms] pictures go by their paths only: {error}");
                return RoomMedia::default();
            }
            images.push(AttachmentRef {
                sha256,
                name: image.name,
                mime_type: image.mime_type,
                size,
            });
        }
        RoomMedia {
            set: (!images.is_empty()).then(|| AttachedSet {
                images,
                files: Vec::new(),
            }),
            note: made.note,
        }
    }

    /// Sends `files` to the paired host `device` for its bot `bot`: each one's path there. None: `wanted` said no
    /// between two parts.
    pub(super) async fn send_room_files(
        &self,
        device: &str,
        host: &str,
        bot: &str,
        files: &[RoomFile],
        wanted: impl Fn() -> bool,
    ) -> R<Option<Vec<String>>> {
        let mut landed = Vec::new();
        for file in files {
            let gone = || format!("The file {} is no longer there.", file.name);
            let Some(path) = self.room_file_path(file).map(PathBuf::from) else {
                return fail(gone());
            };
            let Ok(size) = tokio::fs::metadata(&path).await.map(|info| info.len()) else {
                return fail(gone());
            };
            let upload = uploads::uuid();
            let mut offset = 0;
            loop {
                if !wanted() {
                    return Ok(None);
                }
                let end = (offset + PART).min(size);
                let Ok(data) = read_part(path.clone(), offset, end).await else {
                    return fail(gone());
                };
                let part = json!({
                    "action": "roomFile",
                    "id": bot,
                    "name": file.name,
                    "upload": upload,
                    "index": offset / PART,
                    "last": end == size,
                    "dataBase64": data,
                });
                let answer = match self.host.bots_on(device, &part).await {
                    Ok(answer) => answer,
                    Err(error) if super::room_runs::uncertain_room_ask(&error) => {
                        return Err(error);
                    }
                    Err(error) => {
                        let why = error.message();
                        return fail(if why.contains("cannot roomFile") {
                            format!("{host} needs a newer Momo to get the files of this post.")
                        } else {
                            format!("{} did not reach {host}: {why}", file.name)
                        });
                    }
                };
                if let Some(why) = answer["refused"].as_str() {
                    return fail(why);
                }
                offset = end;
                if end == size {
                    let Some(path) = answer["path"].as_str().filter(|path| !path.is_empty()) else {
                        return fail(format!("{host} did not say where it put {}.", file.name));
                    };
                    landed.push(path.to_owned());
                    break;
                }
            }
        }
        Ok(Some(landed))
    }

    /// One part of a file for a question to come (`roomFile {id, name, upload, index, last, dataBase64}`), from a
    /// device the bot `id` takes messages from.
    pub(super) async fn room_file_here(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        Self::takes_messages(&bot, Some(device), Some(device_name))?;
        let (upload, name) = (text("upload"), text("name"));
        let index = request["index"].as_u64().filter(|index| *index < 1 << 32);
        let data = text("dataBase64");
        let (Some(index), Some(last)) = (index, request["last"].as_bool()) else {
            return fail("roomFile needs index and last.");
        };
        if !(8..=64).contains(&upload.len())
            || !(1..=1024).contains(&name.len())
            || data.len() as u64 > PART.div_ceil(3) * 4
        {
            return fail("roomFile names no file.");
        }
        let Ok(bytes) = STANDARD.decode(data) else {
            return fail("roomFile carries no file.");
        };
        let root = self.room_files()?;
        let part = upload_parts::Part {
            owner: OWNER,
            device_id: device.to_owned(),
            upload: upload.to_owned(),
            index,
            last,
            name: name.to_owned(),
            user_data: root.parent().map(Path::to_owned),
        };
        match upload_parts::accept(part, bytes).await {
            Ok(answer) => Ok(answer),
            Err(fault) => fail(fault.message),
        }
    }

    /// The paths a paired device's question names (`files`), each a finished upload of that device.
    pub(super) async fn asked_files(&self, request: &Value, device: &str) -> R<Vec<String>> {
        let Some(list) = request["files"].as_array().filter(|list| !list.is_empty()) else {
            return Ok(Vec::new());
        };
        if list.len() > FILES_MAX {
            return fail(format!("A question carries at most {FILES_MAX} files."));
        }
        let root = self.room_files()?;
        let store = uploads::open(root.parent().unwrap_or(&root));
        let mut paths = Vec::new();
        for file in list {
            match file.as_str() {
                Some(path) if store.holds(device, path).await => paths.push(path.to_owned()),
                _ => return fail("A file of this question is not here."),
            }
        }
        Ok(paths)
    }
}

/// The bytes `from..to` of a file as base64.
async fn read_part(path: PathBuf, from: u64, to: u64) -> std::io::Result<String> {
    let read = move || {
        use std::io::{Read as _, Seek as _};
        let mut file = std::fs::File::open(path)?;
        file.seek(std::io::SeekFrom::Start(from))?;
        let mut bytes = vec![0; (to - from) as usize];
        file.read_exact(&mut bytes)?;
        Ok(STANDARD.encode(bytes))
    };
    tokio::task::spawn_blocking(read)
        .await
        .map_err(std::io::Error::other)?
}
