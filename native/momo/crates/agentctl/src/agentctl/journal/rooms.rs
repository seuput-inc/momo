//! Bot groups and their rooms (`src/shared/bots.ts` `Room`; Orca's bot groups, `bot-group-schema.ts`, re-implemented):
//! a named set of bots and the one room they talk in with the owner. Kept in `<userData>/rooms.json` beside the items
//! (mode 0o600, one JSON array, written whole on every change); a room keeps its newest `MESSAGES_KEPT` posts.
//!
//! A post records which members it asked to reply (`turns`) and how each one went. A member answers in a chat of its
//! own for this room (`threads`), never its home chat; `seen` says up to which post that chat has been shown the room.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{read_array, write_text};

/// Posts a room keeps.
pub const MESSAGES_KEPT: usize = 200;
/// Members a group holds, at most (Orca's `BotGroupCreate.botIds`).
pub const MEMBERS_MAX: usize = 32;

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
    /// Members this turn handed to, in all its posts.
    #[serde(skip_serializing_if = "is_zero")]
    pub handed: u32,
}

impl RoomTurn {
    pub fn open(&self) -> bool {
        self.state == "asked"
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn is_zero(value: &u32) -> bool {
    *value == 0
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
    /// The members this post asked to reply.
    pub turns: Vec<RoomTurn>,
    /// Replies from the owner's post to this one; `rules::rooms::Chain` ends the chain by it.
    pub hops: u32,
    /// The `seq` of the post its chain began with (its own for the owner's); 0 on a post from before chains.
    #[serde(skip_serializing_if = "is_none_seq")]
    pub root: u64,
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
    /// Per member of this computer (bot id): its chat for this room, made on its first question.
    pub threads: BTreeMap<String, String>,
}

impl RoomRecord {
    /// Adds a post with the next `seq` (newest `MESSAGES_KEPT` kept); its `seq`.
    pub fn post(&mut self, mut message: RoomMessage) -> u64 {
        self.last_seq += 1;
        message.seq = self.last_seq;
        if message.root == 0 {
            message.root = message.seq;
        }
        self.messages.push(message);
        let extra = self.messages.len().saturating_sub(MESSAGES_KEPT);
        self.messages.drain(..extra);
        self.last_seq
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

    /// Forgets what the room kept for a member that left; the group's leader falls to the first member left.
    pub fn drop_member(&mut self, bot: &str) {
        self.members.retain(|member| member != bot);
        self.seen.remove(bot);
        self.threads.remove(bot);
        for turn in self.open_turns_mut(Some(bot)) {
            turn.state = "stopped".to_owned();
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
}

impl Rooms {
    /// Loads `file` (None: memory only); a record without an id or a name is left out. A question an older Momo put in
    /// a home chat is not followed here: its turn reads stopped.
    pub fn new(file: Option<PathBuf>) -> Rooms {
        let rooms = file
            .as_deref()
            .map(read_array)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|room| serde_json::from_value::<RoomRecord>(room).ok())
            .filter(|room| !room.id.is_empty() && !room.name.is_empty())
            .map(|mut room| {
                for message in room.messages.iter_mut().filter(|message| message.root == 0) {
                    for turn in message.turns.iter_mut().filter(|turn| turn.open()) {
                        turn.state = "stopped".to_owned();
                    }
                }
                room
            })
            .collect();
        Rooms { file, rooms }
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

    /// The first of `members` that another group holds, and that group: a bot is in one group at most. Those the group
    /// `id` has already are let be, also when an older Momo put one in two groups.
    pub fn held_elsewhere(&self, id: &str, members: &[String]) -> Option<(String, RoomRecord)> {
        let own = self.rooms.iter().find(|room| room.id == id);
        members
            .iter()
            .filter(|bot| own.is_none_or(|room| !room.members.contains(bot)))
            .find_map(|bot| {
                let mut others = self.rooms.iter().filter(|room| room.id != id);
                let other = others.find(|room| room.members.contains(bot))?;
                Some((bot.clone(), other.clone()))
            })
    }

    pub fn add(&mut self, room: RoomRecord) {
        self.rooms.push(room);
        self.save();
    }

    /// Changes the room `id` and saves; its record as it is now.
    pub fn change(&mut self, id: &str, change: impl FnOnce(&mut RoomRecord)) -> Option<RoomRecord> {
        let room = self.rooms.iter_mut().find(|room| room.id == id)?;
        change(room);
        let changed = room.clone();
        self.save();
        Some(changed)
    }

    pub fn remove(&mut self, id: &str) -> Option<RoomRecord> {
        let at = self.rooms.iter().position(|room| room.id == id)?;
        let removed = self.rooms.remove(at);
        self.save();
        Some(removed)
    }

    /// The chats of `bot` moved with its folder: its room chats follow.
    pub fn move_threads(&mut self, bot: &str, moved: &HashMap<String, String>) {
        let mut changed = false;
        for thread in self
            .rooms
            .iter_mut()
            .filter_map(|room| room.threads.get_mut(bot))
        {
            if let Some(new) = moved.get(thread) {
                thread.clone_from(new);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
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

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let text = serde_json::to_string(&self.rooms).unwrap_or_else(|_| "[]".to_owned());
        if let Err(error) = write_text(file, &text, Some(0o600)) {
            eprintln!("[rooms] not saved: {error}");
        }
    }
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
        assert_eq!(serde_json::from_value::<RoomRecord>(kept).unwrap(), room);
    }
}
