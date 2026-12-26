//! Bot groups and their rooms (`src/shared/bots.ts` `Room`; Orca's bot groups, `bot-group-schema.ts`, re-implemented):
//! a named set of bots and the one room they talk in with the owner. Kept in `<userData>/rooms.json` beside the items
//! (mode 0o600, one JSON array, written whole on every change); a room keeps its newest `MESSAGES_KEPT` posts.
//!
//! A post records which members it asked to reply (`turns`) and how each one went. A member answers in a chat of its
//! own for this room (`threads`), never its home chat; `seen` says up to which post that chat has been shown the room.
//!
//! A member's question to the owner goes to the group's leader first, as a post of that member (`review`). `reviews` says
//! which questions the room has dealt with, in the same record as the posts: one write holds both, so none goes twice.
//!
//! The files of the owner's posts lie in `<userData>/room-files/<room>/<uuid>/<name>`, out of the upload store, whose
//! files last a day; each goes with its post.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;

use super::write_text;
use crate::fs::disk;

/// Posts a room keeps.
pub const MESSAGES_KEPT: usize = 200;
/// Files one post carries, at most.
pub const FILES_MAX: usize = 20;
/// The folder of the posts' files, beside `rooms.json`.
pub const FILES_FOLDER: &str = "room-files";
/// Members a group holds, at most (Orca's `BotGroupCreate.botIds`).
pub const MEMBERS_MAX: usize = 32;
/// Only a recent, explicitly open question may start work after a restart or a lost link.
const RECOVERY_MS: f64 = 60.0 * 60_000.0;
pub const TOO_OLD: &str = "This request is too old to resume. Ask again.";

pub(crate) fn recent_request(at: f64, now: f64) -> bool {
    (0.0..=RECOVERY_MS).contains(&(now - at))
}

/// Prose recorded with a question's pending cards. Kept private until the reply is posted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoomLayout {
    pub text: String,
    pub offsets: Vec<usize>,
}

impl RoomLayout {
    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }
}

/// One member asked to reply to a post.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomTurn {
    /// The bot's id.
    pub bot: String,
    /// Its name when it was asked.
    pub name: String,
    /// `asked`, `replied`, `passed` (nothing to add), `stopped` or `failed`.
    pub state: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The question reached its chat; until then an `asked` turn waits (for its earlier turn, or a relaunch).
    #[serde(skip_serializing_if = "is_false")]
    pub delivered: bool,
    /// It posted with `momo_room` in this turn, so its final words are not posted again.
    #[serde(skip_serializing_if = "is_false")]
    pub posted: bool,
    /// A successful call can precede the answer, or a restart. Never sent in a group snapshot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_ui: Vec<Value>,
    #[serde(skip_serializing_if = "RoomLayout::is_empty")]
    pub pending_layout: RoomLayout,
    /// Handed off to a chat or a paired host. A quit here must not turn this into a new question.
    #[serde(skip_serializing_if = "is_false")]
    pub awaiting_receipt: bool,
    /// One automatic attempt, including across a second relaunch.
    #[serde(skip_serializing_if = "is_false")]
    pub retried: bool,
    /// Only this launch: the original chat or the paired host may still be coming back.
    #[serde(skip)]
    pub restored: bool,
    /// A new question addressed to a host known to be offline fails at once. Pending work waits for the link.
    #[serde(skip)]
    pub offline: bool,
    /// A paired computer's bot asked on its own: by itself (a report to the leader), or by a post outside its turn. It is
    /// asked only as a post from that computer would be (`asked_admitted`).
    #[serde(skip_serializing_if = "is_false")]
    pub admit: bool,
    /// Members this turn handed to, in all its posts.
    #[serde(skip_serializing_if = "is_zero")]
    pub handed: u32,
}

impl RoomTurn {
    pub fn clear_pending_ui(&mut self) {
        self.pending_ui.clear();
        self.pending_layout = RoomLayout::default();
    }

    pub fn open(&self) -> bool {
        self.state == "asked"
    }

    /// A launch that missed the receipt must first observe the original chat or ask its host.
    pub fn with_member(&self) -> bool {
        self.delivered || self.posted || self.restored && self.awaiting_receipt
    }

    pub fn recent(&self, now: f64) -> bool {
        self.at.as_bytes().get(4) == Some(&b'-')
            && crate::clock::parse_iso(&self.at).is_some_and(|at| recent_request(at, now))
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// A file of a post.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomFile {
    pub name: String,
    /// `<room>/<uuid>/<name>` in the files' folder, whatever the computer's own separator is.
    pub path: String,
    pub mime_type: String,
    pub size: u64,
}

impl RoomFile {
    /// Where it lies under `root`; None for a path of any other shape.
    pub fn at(&self, root: &Path) -> Option<PathBuf> {
        let relative = Path::new(&self.path);
        let parts = relative.components();
        (parts.clone().count() == 3 && parts.into_iter().all(|p| matches!(p, Component::Normal(_))))
            .then(|| root.join(relative.components().collect::<PathBuf>()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomMessage {
    pub id: String,
    /// Per room, from 1.
    pub seq: u64,
    pub at: String,
    /// `owner`, or the bot's id.
    pub author: String,
    /// The bot's name when it posted; empty for the owner.
    pub name: String,
    pub text: String,
    /// Successful momo_ui calls in this reply, in transcript order. Replaying one post is self-contained.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ui_messages: Vec<Value>,
    /// UTF-16 offsets in `text`, one per envelope. Absent on old posts, which put all cards last.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ui_offsets: Vec<usize>,
    /// The files the owner attached.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<RoomFile>,
    /// The members this post asked to reply.
    pub turns: Vec<RoomTurn>,
    /// Replies from the owner's post to this one; `rules::rooms::Chain` ends the chain by it.
    pub hops: u32,
    /// The `seq` of the post its chain began with (its own for the owner's); 0 on a post from before chains.
    #[serde(skip_serializing_if = "is_none_seq")]
    pub root: u64,
    /// The member's question to the owner that this post brings to the leader (`work/room_reviews.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<RoomReview>,
}

/// The question an item of the post's author waits on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomReview {
    /// The item's id.
    pub item: String,
    pub number: u32,
    /// The question's id (`ItemQuestion.id`).
    pub question: u64,
}

/// What a room did with the questions of one item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ItemReviews {
    /// The newest question it dealt with, whether or not the leader got it. Only a newer one is new.
    pub last: u64,
    /// Those the leader got, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sent: Vec<u64>,
}

/// What a room did with the questions of one member.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemberReviews {
    /// The leader (bot id) the member's questions go to since its baseline. Empty: what it asks when it is heard next
    /// stays with the owner.
    pub lead: String,
    /// Per item id.
    pub items: BTreeMap<String, ItemReviews>,
}

fn is_none_seq(value: &u64) -> bool {
    *value == 0
}

/// A group. The hand-off limits an older Momo kept here (`maxHandoffDepth`, `maxHandoffsPerTurn`) are read over: the
/// loop guard follows the group's size.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RoomRecord {
    pub id: String,
    pub name: String,
    /// Its bots' ids.
    pub members: Vec<String>,
    /// Who replies to an owner's post that mentions nobody: `all`, `mentions` (nobody) or `bot:<id>` (the leader).
    pub reply_mode: String,
    pub created_at: String,
    pub messages: Vec<RoomMessage>,
    /// The newest `seq` given.
    pub last_seq: u64,
    /// Per member (bot id): the newest post its chat for this room has been shown.
    pub seen: BTreeMap<String, u64>,
    /// The newest post the owner has read, on whichever device; None in a file from before it was kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_seen: Option<u64>,
    /// Per member (bot id): its chat for this room, made on its first question on the computer the bot is on.
    pub threads: BTreeMap<String, String>,
    /// Per member (bot id): its questions dealt with.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reviews: BTreeMap<String, MemberReviews>,
}

impl RoomRecord {
    pub(crate) fn has_post(&self, id: &str) -> bool {
        self.messages.iter().any(|message| message.id == id)
    }

    /// Adds a post with the next `seq` (newest `MESSAGES_KEPT` kept); its `seq`.
    pub fn post(&mut self, mut message: RoomMessage) -> u64 {
        self.last_seq += 1;
        message.seq = self.last_seq;
        if message.root == 0 {
            message.root = message.seq;
        }
        if message.author == "owner" {
            // Whoever writes in the room has it open.
            self.owner_seen = Some(self.last_seq);
        }
        self.messages.push(message);
        let extra = self.messages.len().saturating_sub(MESSAGES_KEPT);
        self.messages.drain(..extra);
        self.last_seq
    }

    /// Whether the owner has not read up to the post `seq` yet.
    pub fn unread(&self, seq: u64) -> bool {
        let seq = seq.min(self.last_seq);
        self.owner_seen.is_none_or(|seen| seen < seq)
    }

    /// The owner read the room up to the post `seq`.
    pub fn read_to(&mut self, seq: u64) {
        if self.unread(seq) {
            self.owner_seen = Some(seq.min(self.last_seq));
        }
    }

    /// The files the question of `bot` on the post `seq` goes with: that post's own, and those of the owner's post its
    /// chain began with unless the bot was asked on that one too.
    pub fn question_files(&self, seq: u64, bot: &str) -> Vec<&RoomFile> {
        let at = |seq: u64| self.messages.iter().find(|message| message.seq == seq);
        let Some(post) = at(seq) else {
            return Vec::new();
        };
        let began = at(post.root).filter(|root| {
            let mut turns = root.turns.iter();
            root.seq != seq && !turns.any(|turn| turn.bot == bot && turn.delivered)
        });
        let began = began.into_iter().flat_map(|root| &root.attachments);
        post.attachments.iter().chain(began).collect()
    }

    /// The turns still open, newest post last; `bot`: only that member's.
    pub fn open_turns<'a>(
        &'a self,
        bot: Option<&'a str>,
    ) -> impl Iterator<Item = (&'a RoomMessage, &'a RoomTurn)> {
        self.messages.iter().flat_map(move |message| {
            message
                .turns
                .iter()
                .filter(move |turn| turn.open() && bot.is_none_or(|bot| turn.bot == bot))
                .map(move |turn| (message, turn))
        })
    }

    pub fn open_turns_mut<'a>(
        &'a mut self,
        bot: Option<&'a str>,
    ) -> impl Iterator<Item = &'a mut RoomTurn> {
        self.messages
            .iter_mut()
            .flat_map(|message| message.turns.iter_mut())
            .filter(move |turn| turn.open() && bot.is_none_or(|bot| turn.bot == bot))
    }

    /// The calls the bots made in the chain that began at `root`: who called whom, by id.
    pub fn chain_calls(&self, root: u64) -> impl Iterator<Item = (&str, &str)> {
        self.messages
            .iter()
            .filter(move |message| message.root == root && message.author != "owner")
            .flat_map(|message| {
                let turns = message.turns.iter();
                turns.map(|turn| (message.author.as_str(), turn.bot.as_str()))
            })
    }

    /// Takes back the post `seq` that brings a member's question to the leader, which it never reached: the question is
    /// as good as new, unless another bot leads by now.
    pub fn take_back_review(&mut self, seq: u64) {
        let at = self.messages.iter().position(|post| {
            let mut turns = post.turns.iter();
            post.seq == seq && post.review.is_some() && turns.all(|t| t.open() && !t.delivered)
        });
        let Some(at) = at else {
            return;
        };
        let post = self.messages.remove(at);
        let asked = post.review.unwrap_or_default();
        if let Some(had) = self.reviews.get_mut(&post.author)
            && let Some(item) = had.items.get_mut(&asked.item)
        {
            item.sent.retain(|sent| *sent != asked.question);
            if item.last == asked.question && post.turns.iter().any(|turn| turn.bot == had.lead) {
                item.last -= 1;
            }
        }
    }

    /// Forgets what the room kept for a member that left; the group's leader falls to the first member left.
    pub fn drop_member(&mut self, bot: &str) {
        self.members.retain(|member| member != bot);
        self.seen.remove(bot);
        self.threads.remove(bot);
        self.reviews.remove(bot);
        for turn in self.open_turns_mut(Some(bot)) {
            turn.state = "stopped".to_owned();
            turn.clear_pending_ui();
        }
        if self.reply_mode == format!("bot:{bot}") {
            self.reply_mode = self
                .members
                .first()
                .map_or_else(|| "all".to_owned(), |first| format!("bot:{first}"));
        }
    }
}

/// The rooms.
pub struct Rooms {
    file: Option<PathBuf>,
    rooms: Vec<RoomRecord>,
    /// Rows we cannot interpret, at their original positions among the readable rooms.
    /// Never expose them to a page, normalize their JSON, or assume we know all their files.
    preserved: Vec<(usize, Box<RawValue>)>,
    /// Without a readable outer array even inserting a new group would replace unknown data.
    unreadable: bool,
}

impl Rooms {
    /// Loads `file` (None: memory only); a record without an id or a name is left out. A question an older Momo put in
    /// a home chat is not followed here: its turn reads stopped.
    pub fn new(file: Option<PathBuf>) -> Rooms {
        let clock = super::system_clock();
        Self::at(file, clock())
    }

    pub(crate) fn at(file: Option<PathBuf>, now: f64) -> Rooms {
        let rows = match file.as_deref().map(std::fs::read) {
            None => Ok(None),
            Some(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Some(result) => result.and_then(|bytes| {
                serde_json::from_slice::<Vec<Box<RawValue>>>(&bytes)
                    .map(Some)
                    .map_err(std::io::Error::other)
            }),
        };
        let unreadable = rows.is_err();
        let rows = rows.ok().flatten();
        let loaded = rows.is_some();
        let mut preserved = Vec::new();
        let mut closed = false;
        let rooms = rows
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .filter_map(|(index, raw)| {
                let room = serde_json::from_str::<RoomRecord>(raw.get())
                    .ok()
                    .filter(|room| !room.id.is_empty() && !room.name.is_empty());
                if room.is_none() {
                    preserved.push((index, raw));
                }
                room
            })
            .map(|mut room| {
                for message in &mut room.messages {
                    for turn in message.turns.iter_mut().filter(|turn| turn.open()) {
                        if message.root == 0 {
                            turn.state = "stopped".to_owned();
                        } else if turn.recent(now) {
                            turn.restored = true;
                            // A post proves acceptance even when it beat the receipt.
                            turn.delivered |= turn.posted;
                        } else if turn.posted {
                            turn.state = "replied".to_owned();
                        } else {
                            turn.state = "failed".to_owned();
                            turn.error = Some(TOO_OLD.to_owned());
                        }
                        if !turn.open() {
                            turn.awaiting_receipt = false;
                            turn.clear_pending_ui();
                            closed = true;
                        }
                    }
                }
                // What an older Momo kept counts as read: it never said otherwise.
                room.owner_seen.get_or_insert(room.last_seq);
                room
            })
            .collect();
        let rooms = Rooms {
            file,
            rooms,
            preserved,
            unreadable,
        };
        // A clock correction must not resurrect expired turns.
        if closed {
            rooms.save();
        }
        if loaded && rooms.preserved.is_empty() {
            rooms.sweep_files();
        }
        rooms
    }

    /// The folder of the posts' files; None without a file of its own.
    pub fn files(&self) -> Option<PathBuf> {
        Some(self.file.as_ref()?.with_file_name(FILES_FOLDER))
    }

    /// Removes the files no post names: those of a post a quit cut off. Nothing when the rooms could not be read.
    fn sweep_files(&self) {
        let Some(root) = self.files() else {
            return;
        };
        let entries = |dir: &Path| -> Vec<PathBuf> {
            let read = real_folder(dir).then(|| std::fs::read_dir(dir));
            let read = read.into_iter().flatten().flatten().flatten();
            read.map(|entry| entry.path())
                .filter(|path| real_folder(path))
                .collect()
        };
        let folders = entries(&root);
        if folders.is_empty() {
            return;
        }
        let named = self.rooms.iter().flat_map(|room| &room.messages);
        let kept: HashSet<PathBuf> = named
            .flat_map(|message| &message.attachments)
            .filter_map(|file| Some(file.at(&root)?.parent()?.to_owned()))
            .collect();
        for room in folders {
            let uploads = entries(&room);
            let gone: Vec<&PathBuf> = uploads.iter().filter(|dir| !kept.contains(*dir)).collect();
            for dir in &gone {
                let _ = std::fs::remove_dir_all(dir);
            }
            if gone.len() == uploads.len() {
                // Empty by now, unless something lies in it that is not Momo's.
                let _ = std::fs::remove_dir(room);
            }
        }
    }

    /// Removes the files `before` named and the room does not any more.
    fn drop_files(&self, before: Vec<RoomFile>, room: Option<&RoomRecord>) {
        let Some(root) = self.files().filter(|_| !before.is_empty()) else {
            return;
        };
        let kept: HashSet<&str> = room
            .into_iter()
            .flat_map(|room| &room.messages)
            .flat_map(|message| &message.attachments)
            .map(|file| file.path.as_str())
            .collect();
        for file in before
            .iter()
            .filter(|file| !kept.contains(file.path.as_str()))
        {
            let at = file.at(&root);
            let Some((folder, room)) = at
                .as_deref()
                .and_then(Path::parent)
                .and_then(|folder| Some((folder, folder.parent()?)))
            else {
                continue;
            };
            if [&root, room, folder].into_iter().all(real_folder) {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }

    pub fn all(&self) -> &[RoomRecord] {
        &self.rooms
    }

    /// The room `key` names: its id, else its name in any case.
    pub fn find(&self, key: &str) -> Option<&RoomRecord> {
        let key = key.trim();
        self.rooms.iter().find(|room| room.id == key).or_else(|| {
            self.rooms
                .iter()
                .find(|room| room.name.to_lowercase() == key.to_lowercase())
        })
    }

    pub fn add(&mut self, room: RoomRecord) -> bool {
        if self.unreadable {
            return false;
        }
        self.rooms.push(room);
        self.save();
        true
    }

    /// The last check and the append take one journal lock. Only a new post owns the
    /// questions it starts. None means that the room went away while taking uploads.
    pub(crate) fn post_once(&mut self, id: &str, message: RoomMessage) -> Option<bool> {
        if self.find(id)?.has_post(&message.id) {
            return Some(false);
        }
        self.change(id, |room| {
            room.post(message);
        })?;
        Some(true)
    }

    /// Changes the room `id` and saves; its record as it is now.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut RoomRecord)) -> Option<RoomRecord> {
        let room = self.rooms.iter_mut().find(|room| room.id == id)?;
        let before = files_of(room);
        change(room);
        let changed = room.clone();
        if self.save() && self.preserved.is_empty() {
            self.drop_files(before, Some(&changed));
        }
        Some(changed)
    }

    pub fn remove(&mut self, id: &str) -> Option<RoomRecord> {
        let at = self.rooms.iter().position(|room| room.id == id)?;
        let removed = self.rooms.remove(at);
        for (skipped, (index, _)) in self.preserved.iter_mut().enumerate() {
            if *index - skipped > at {
                *index -= 1;
            }
        }
        if self.save() && self.preserved.is_empty() {
            self.drop_files(files_of(&removed), None);
            if let Some(root) = self.files() {
                // Empty by now, unless a post was still coming in.
                let _ = std::fs::remove_dir(root.join(&removed.id));
            }
        }
        Some(removed)
    }

    /// The chats of `bot` moved with its folder: its room chats follow.
    pub fn move_threads(
        &mut self,
        bot: &str,
        moved: &HashMap<String, String>,
    ) -> Result<(), String> {
        let mut previous = Vec::new();
        for (index, room) in self.rooms.iter_mut().enumerate() {
            if let Some(thread) = room.threads.get_mut(bot)
                && let Some(new) = moved.get(thread).filter(|next| *next != thread)
            {
                previous.push((index, std::mem::replace(thread, new.clone())));
            }
        }
        if !previous.is_empty()
            && let Some(file) = &self.file
            && let Err(error) = self.encoded().and_then(|text| {
                crate::disk::saves::SAVES
                    .commit(file, text.as_bytes(), 0o600)
                    .map_err(|e| e.message)
            })
        {
            for (index, thread) in previous {
                self.rooms[index].threads.insert(bot.into(), thread);
            }
            return Err(error);
        }
        Ok(())
    }

    /// A deleted bot leaves every group it was in.
    pub fn remove_bot(&mut self, bot: &str) {
        let mut changed = false;
        for room in &mut self.rooms {
            if room.members.iter().any(|member| member == bot) {
                room.drop_member(bot);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    /// Every writer, including a folder move, must put the original unreadable rows back.
    fn encoded(&self) -> Result<String, String> {
        if self.unreadable {
            return Err("The group journal could not be read.".into());
        }
        if self.preserved.is_empty() {
            return serde_json::to_string(&self.rooms).map_err(|e| e.to_string());
        }
        let records = self
            .rooms
            .iter()
            .map(serde_json::value::to_raw_value)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        let mut rows: Vec<&RawValue> = records.iter().map(AsRef::as_ref).collect();
        for (index, raw) in &self.preserved {
            rows.insert(*index, raw);
        }
        serde_json::to_string(&rows).map_err(|e| e.to_string())
    }

    /// Whether the file holds the rooms as they are now (or there is none).
    fn save(&self) -> bool {
        let Some(file) = &self.file else { return true };
        if let Err(error) = self
            .encoded()
            .and_then(|text| write_text(file, &text, Some(0o600)))
        {
            eprintln!("[rooms] not saved: {error}");
            return false;
        }
        true
    }
}

/// Whether `path` is a folder itself. A link (or a Windows junction) in the files' folder is none of Momo's: it is
/// neither followed nor removed, so nothing it leads to is ever deleted.
fn real_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|info| info.is_dir() && !disk::linked(&info))
}

fn files_of(room: &RoomRecord) -> Vec<RoomFile> {
    let messages = room.messages.iter();
    messages
        .flat_map(|message| message.attachments.iter().cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_with_an_older_momos_limits_loads_whole() {
        let old = serde_json::json!({
            "id": "r", "name": "Team", "members": ["b1", "b2"], "replyMode": "bot:b2", "lastSeq": 1,
            "maxHandoffDepth": 0, "maxHandoffsPerTurn": 3,
            "messages": [{ "id": "m", "seq": 1, "author": "owner", "text": "hi", "root": 1, "turns": [] }],
        });
        let room: RoomRecord = serde_json::from_value(old).unwrap();
        assert_eq!((room.members.len(), room.messages.len()), (2, 1));
        assert_eq!(room.reply_mode, "bot:b2");
        // One without them, as it is written now, reads the same.
        let kept = serde_json::to_value(&room).unwrap();
        assert!(kept.get("maxHandoffDepth").is_none());
        assert!(kept["messages"][0].get("uiMessages").is_none());
        assert!(kept["messages"][0].get("uiOffsets").is_none());
        assert_eq!(serde_json::from_value::<RoomRecord>(kept).unwrap(), room);
    }
}
