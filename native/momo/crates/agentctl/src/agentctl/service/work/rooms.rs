//! Bot groups and their rooms (Orca's bot groups, `BotGroupChat.tsx`, `BotGroupReplyPicker.tsx`,
//! `BotGroupMembersDialog.tsx`, `shared/bots/bot-group.ts`, re-implemented; control-tools.md › Bots, items and rooms).
//!
//! - The owner makes a group of bots (`roomCreate {name, bots, replyMode?, maxHandoffDepth?, maxHandoffsPerTurn?}`),
//!   changes any of these (`roomUpdate {id, …}`) and deletes it (`roomDelete`): the bots and their chats stay.
//! - The owner's post (`roomPost {id, text, messageId}`; a repeat of one message id posts once) asks exactly the members
//!   it @mentions, everyone on `@all` / `@전체`, and with no mention who the reply mode names (`rules::rooms`). They are
//!   asked together, each in its own chat for the room (`room_runs.rs`), with the room's posts since that chat last
//!   read it (`CONTEXT_MAX` characters, the oldest dropped first).
//! - A member's answer is its turn's last words; `momo_room {"action":"post"}` posts at any other time. A member it
//!   @mentions is asked next, while `rules::rooms::Budget` lasts, so bots never call each other forever.
//! - Stop (`roomStop {id, bot?}`) ends every ask still open, or that bot's.

use std::path::Path;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::host::Deadline;
use super::super::types::{ControlTab, RoomArgs};
use super::bots::new_id;
use super::bots_share::AskedRoom;
use super::room_runs::{Said, goes_on};
use crate::agentctl::journal::bots::{BotRecord, specialty};
use crate::agentctl::journal::rooms::{MEMBERS_MAX, RoomMessage, RoomRecord};
use crate::agentctl::rules::mail::{Mail, MailKind};
use crate::agentctl::rules::rooms::{
    DEPTH_DEFAULT, DEPTH_MAX, HANDOFFS_DEFAULT, HANDOFFS_MAX, mentions, repliers,
};
use crate::aimemory::value::iso;

/// A group's name, at most.
const NAME_MAX: usize = 80;
/// One post, at most.
pub(super) const POST_MAX: usize = 20_000;
/// The room's earlier posts a member is shown with an ask, at most (Orca's `BOT_GROUP_CONTEXT_MAX`).
const CONTEXT_MAX: usize = 24_000;
/// Posts `read` shows unless told otherwise, and at most.
const READ_DEFAULT: usize = 20;
const READ_MAX: usize = 200;

/// A group's member: one of this computer's bots, or a paired host's from the copy kept of it (`device`; orca-bots-
/// remote, Orca's `bot-group-remote.ts:57-140`: a group with another computer's bots lives on this one).
#[derive(Clone, Debug)]
pub(super) struct Member {
    pub id: String,
    pub name: String,
    pub device: Option<String>,
    /// What it is for, in one line (`SOUL.md`'s first paragraph).
    pub role: Option<String>,
}

impl Member {
    fn local(bot: &BotRecord) -> Member {
        Member {
            id: bot.id.clone(),
            name: bot.name.clone(),
            device: None,
            role: specialty(Path::new(&bot.folder)),
        }
    }

    fn remote(device: &str, bot: &Value) -> Option<Member> {
        let text = |key: &str| bot.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Member {
            id: text("id")?,
            name: text("name")?,
            device: Some(device.to_owned()),
            role: text("specialty").filter(|role| !role.is_empty()),
        })
    }
}

/// A post as one line of the room's history.
fn line_of(message: &RoomMessage) -> String {
    let who = if message.author == "owner" {
        "Owner"
    } else {
        message.name.as_str()
    };
    format!("{who}: {}", message.text)
}

/// The newest lines that fit `CONTEXT_MAX`, oldest first.
fn fit(lines: Vec<String>) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut size = 0;
    for line in lines.into_iter().rev() {
        size += line.chars().count() + 1;
        if size > CONTEXT_MAX && !kept.is_empty() {
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    kept.join("\n")
}

/// Who is in the group, one line each: the name, who leads, what it is for. The leader is also told how to share work
/// out, since the owner's words come to it first.
fn roster(room: &RoomRecord, bot: &Member, members: &[Member]) -> String {
    let leads = |member: &Member| room.reply_mode == format!("bot:{}", member.id);
    let mut lines = vec!["Members:".to_owned()];
    for member in members {
        let mut marks = Vec::new();
        if member.id == bot.id {
            marks.push("you");
        }
        if leads(member) {
            marks.push("leads");
        }
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!(" ({})", marks.join(", "))
        };
        let role = member.role.as_deref().map(|role| format!(": {role}"));
        lines.push(format!(
            "- {}{marks}{}",
            member.name,
            role.unwrap_or_default()
        ));
    }
    if leads(bot) && members.len() > 1 && room.max_handoff_depth > 0 {
        lines.push(format!(
            "You lead: do your own part yourself, and give a part that fits another member's role to it by writing \
             @its name and the task in your answer. When you need its result to sum up for the owner, ask it to end \
             with @{}.",
            bot.name
        ));
    }
    lines.join("\n")
}

/// What a member is told with the question of post `seq`: the post, who is in the group (each time: members, the leader
/// and roles change), and the room since it last read it. None once the room no longer keeps the post. `chat`: its own
/// chat for the room, whose first question also brings its own earlier posts, which a chat made anew never saw.
pub(super) fn ask_text(
    room: &RoomRecord,
    seq: u64,
    bot: &Member,
    members: &[Member],
    chat: bool,
) -> Option<String> {
    let post = room.messages.iter().find(|message| message.seq == seq)?;
    let seen = room.seen.get(&bot.id).copied();
    let first = chat && seen.is_none();
    let earlier = fit(room
        .messages
        .iter()
        .filter(|message| {
            message.seq > seen.unwrap_or(0)
                && message.seq < seq
                && (first || message.author != bot.id)
        })
        .map(line_of)
        .collect());
    let mut text = format!(
        "In the group “{}” (room {}), {}\n\n{}",
        room.name,
        room.id,
        line_of(post),
        roster(room, bot, members)
    );
    if !earlier.is_empty() {
        text.push_str(&format!(
            "\n\nEarlier in the room since you last read it:\n{earlier}"
        ));
    }
    Some(text)
}

/// A group's question to a member: a mail that starts a turn.
pub(super) fn room_mail(id: &str, from: &str, text: &str, now: f64) -> Mail {
    Mail::new(id, "momo", from, "", MailKind::Question, text, now)
}

/// A whole number of the owner's between 0 (`least`) and `most`; None when the request leaves it out.
fn limit_of(request: &Value, key: &str, least: u32, most: u32) -> R<Option<u32>> {
    let Some(value) = request.get(key).filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    match value.as_u64().and_then(|value| u32::try_from(value).ok()) {
        Some(value) if (least..=most).contains(&value) => Ok(Some(value)),
        _ => fail(format!("{key} is a whole number from {least} to {most}.")),
    }
}

/// The reply mode the owner picked, checked against the group's members.
fn mode_of(mode: Option<String>, members: &[String]) -> R<Option<String>> {
    let Some(mode) = mode else { return Ok(None) };
    let valid = mode == "all"
        || mode == "mentions"
        || mode
            .strip_prefix("bot:")
            .is_some_and(|bot| members.iter().any(|member| member == bot));
    if valid {
        Ok(Some(mode))
    } else {
        fail("replyMode is all, mentions or bot:<a member's id>.")
    }
}

impl AgentControl {
    /// The bots `keys` name (ids or names; a paired host's from its copy), each once; refused when one is unknown, there
    /// are too many, or none is this computer's (Orca's `groupNeedsLocalBot`: the group lives where its bots are).
    fn room_members(&self, keys: &[Value]) -> R<Vec<String>> {
        let mut members: Vec<String> = Vec::new();
        let mut local = false;
        for key in keys.iter().filter_map(Value::as_str) {
            let found = self.bots().find(key).map(|bot| bot.id.clone());
            let id = match found {
                Some(id) => {
                    local = true;
                    id
                }
                None => {
                    let remote = self.across().copies.bot(key);
                    match remote.and_then(|(_, bot)| bot.get("id")?.as_str().map(str::to_owned)) {
                        Some(id) => id,
                        None => return fail(format!("No bot \"{key}\".")),
                    }
                }
            };
            if !members.contains(&id) {
                members.push(id);
            }
        }
        if members.is_empty() {
            return fail("A group needs at least one bot.");
        }
        if members.len() > MEMBERS_MAX {
            return fail(format!("A group holds up to {MEMBERS_MAX} bots."));
        }
        if !local {
            return fail(
                "A group needs one of this computer's bots: another computer's bots join beside them.",
            );
        }
        Ok(members)
    }

    /// The owner's group change (`BotsRequest` `roomCreate`, `roomUpdate`, `roomDelete`, `roomPost`, `roomStop`).
    pub async fn owner_room(&self, request: &Value) -> R<()> {
        let text = |key: &str| {
            request
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let id = text("id").unwrap_or_default();
        let name = text("name");
        if let Some(name) = &name
            && name.chars().count() > NAME_MAX
        {
            return fail(format!("A group's name is at most {NAME_MAX} characters."));
        }
        let taken = |name: &str, except: &str| {
            self.rooms()
                .all()
                .iter()
                .any(|room| room.id != except && room.name.to_lowercase() == name.to_lowercase())
        };
        let depth = limit_of(request, "maxHandoffDepth", 0, DEPTH_MAX)?;
        let handoffs = limit_of(request, "maxHandoffsPerTurn", 1, HANDOFFS_MAX)?;
        match request.get("action").and_then(Value::as_str).unwrap_or("") {
            "roomCreate" => {
                let Some(name) = name else {
                    return fail("A group needs a name.");
                };
                if taken(&name, "") {
                    return fail(format!("There is already a group named \"{name}\"."));
                }
                let keys = request
                    .get("bots")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let members = self.room_members(&keys)?;
                // The first bot picked leads: it answers what the owner asks nobody by name.
                let reply_mode = mode_of(text("replyMode"), &members)?
                    .unwrap_or_else(|| format!("bot:{}", members[0]));
                self.rooms().add(RoomRecord {
                    id: new_id("room"),
                    name,
                    members,
                    reply_mode,
                    max_handoff_depth: depth.unwrap_or(DEPTH_DEFAULT),
                    max_handoffs_per_turn: handoffs.unwrap_or(HANDOFFS_DEFAULT),
                    created_at: iso(self.now().max(0.0) as u64),
                    ..RoomRecord::default()
                });
            }
            "roomUpdate" => {
                let Some(room) = self.rooms().find(&id).cloned() else {
                    return fail("That group is gone.");
                };
                if let Some(name) = &name
                    && taken(name, &room.id)
                {
                    return fail(format!("There is already a group named \"{name}\"."));
                }
                let members = match request.get("bots").and_then(Value::as_array) {
                    Some(keys) => Some(self.room_members(keys)?),
                    None => None,
                };
                let mode = mode_of(text("replyMode"), members.as_ref().unwrap_or(&room.members))?;
                let leaving: Vec<String> = members.as_ref().map_or_else(Vec::new, |members| {
                    let gone = room.members.iter().filter(|bot| !members.contains(bot));
                    gone.cloned().collect()
                });
                for bot in &leaving {
                    self.stop_turns(&room, Some(bot)).await;
                }
                self.rooms().change(&room.id, |record| {
                    if let Some(name) = name {
                        record.name = name;
                    }
                    if let Some(members) = members {
                        record.members = members;
                        for bot in &leaving {
                            record.drop_member(bot);
                        }
                    }
                    if let Some(mode) = mode {
                        record.reply_mode = mode;
                    }
                    if let Some(depth) = depth {
                        record.max_handoff_depth = depth;
                    }
                    if let Some(handoffs) = handoffs {
                        record.max_handoffs_per_turn = handoffs;
                    }
                });
            }
            "roomDelete" => {
                let Some(room) = self.rooms().find(&id).cloned() else {
                    return fail("That group is gone.");
                };
                self.stop_turns(&room, None).await;
                self.rooms().remove(&room.id);
            }
            "roomPost" => {
                self.room_post(&id, &text("text").unwrap_or_default(), text("messageId"))?;
            }
            "roomStop" => self.room_stop(&id, text("bot").as_deref()).await?,
            other => return fail(format!("bots: no action {other}")),
        }
        self.bots_changed();
        Ok(())
    }

    /// The owner's post: kept, then each member it names, or the reply mode does, is asked.
    fn room_post(&self, id: &str, text: &str, message_id: Option<String>) -> R<()> {
        if text.is_empty() {
            return fail("A post needs text.");
        }
        if text.chars().count() > POST_MAX {
            return fail(format!("A post is at most {POST_MAX} characters."));
        }
        let Some(room) = self.rooms().find(id).cloned() else {
            return fail("That group is gone.");
        };
        // A post sent again (its answer lost) is posted once.
        if let Some(message_id) = &message_id
            && room
                .messages
                .iter()
                .any(|message| message.id == *message_id)
        {
            return Ok(());
        }
        let now = self.now();
        let message = RoomMessage {
            id: message_id.unwrap_or_else(|| new_id("post")),
            at: iso(now.max(0.0) as u64),
            author: "owner".to_owned(),
            text: text.to_owned(),
            ..RoomMessage::default()
        };
        let members = self.room_members_of(&room);
        let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        let asked = repliers(&room.reply_mode, &ids, &mentions(text, &names))
            .into_iter()
            .map(|index| members[index].clone())
            .collect();
        self.room_ask(&room.id, message, asked)
    }

    /// The room's members, in member order: this computer's bots, and a paired host's from the copy kept of it.
    pub(super) fn room_members_of(&self, room: &RoomRecord) -> Vec<Member> {
        room.members
            .iter()
            .filter_map(|member| {
                let local = self.bots().find(member).map(Member::local);
                local.or_else(|| {
                    let (device, bot) = self.across().copies.bot(member)?;
                    Member::remote(&device, &bot)
                })
            })
            .collect()
    }

    /// Stops the turn the chat `path` of this computer runs, or waits to go on with; whether one did.
    pub(super) async fn stop_chat(&self, path: &str) -> bool {
        let Some(tab) = self.chat_tab(path).filter(|tab| tab.busy || goes_on(tab)) else {
            return false;
        };
        let _ = self
            .host
            .command(
                &tab.tab_id,
                &json!({ "type": "abort" }),
                Deadline::Ms(self.tuning.state_timeout_ms),
            )
            .await;
        true
    }

    /// `momo_room`: a bot's chat lists its groups, reads a room and posts in it. A paired host's chat this computer
    /// holds is that bot's chat here (its copy names the folder); a group on a paired device that asked one of this
    /// computer's bots (`roomAsk`) is listed too, and the bot's post to it goes back to that device.
    pub async fn room_tool(&self, caller: &ControlTab, args: RoomArgs) -> R<String> {
        let member = match caller.device.as_deref() {
            Some(device) => {
                let bot = self.across().copies.bot_in_folder(device, &caller.cwd);
                bot.and_then(|bot| Member::remote(device, &bot))
            }
            None => self
                .bot_of_folder(&caller.cwd)
                .map(|bot| Member::local(&bot)),
        };
        let Some(bot) = member else {
            return fail("momo_room works in a bot's chat");
        };
        let rooms: Vec<RoomRecord> = self
            .rooms()
            .all()
            .iter()
            .filter(|room| room.members.contains(&bot.id))
            .cloned()
            .collect();
        let away: Vec<AskedRoom> = if bot.device.is_none() {
            let asked = self.across().asked.clone();
            asked
                .into_iter()
                .filter(|asked| asked.bot == bot.id)
                .collect()
        } else {
            Vec::new()
        };
        if args.action == "list" {
            if rooms.is_empty() && away.is_empty() {
                return Ok("You are in no group.".to_owned());
            }
            let lines: Vec<String> = rooms
                .iter()
                .map(|room| {
                    let names: Vec<String> = self
                        .room_members_of(room)
                        .into_iter()
                        .filter(|member| member.id != bot.id)
                        .map(|member| member.name)
                        .collect();
                    format!(
                        "- {} (room {}): with {}; {} posts",
                        room.name,
                        room.id,
                        if names.is_empty() {
                            "nobody else".to_owned()
                        } else {
                            names.join(", ")
                        },
                        room.messages.len()
                    )
                })
                .chain(away.iter().map(|asked| {
                    format!(
                        "- {} (room {}): on {}; each question brings its posts",
                        asked.name, asked.room, asked.device_name
                    )
                }))
                .collect();
            return Ok(lines.join("\n"));
        }
        let Some(key) = args
            .room
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        else {
            return fail(format!("{} needs room (its id or name).", args.action));
        };
        let named = |id: &str, name: &str| id == key || name.to_lowercase() == key.to_lowercase();
        let Some(room) = rooms
            .iter()
            .find(|room| named(&room.id, &room.name))
            .cloned()
        else {
            if let Some(asked) = away.iter().find(|asked| named(&asked.room, &asked.name)) {
                return self.room_tool_away(&bot, asked, &args).await;
            }
            return fail(format!(
                "You are in no group \"{key}\". momo_room {{\"action\":\"list\"}} lists yours."
            ));
        };
        // The chat it answers this room in, or another of the bot's.
        let own =
            caller.session_path.is_some() && self.room_chat(&room, &bot.id) == caller.session_path;
        match args.action.as_str() {
            "read" => {
                let limit = args
                    .limit
                    .map_or(READ_DEFAULT, |limit| limit as usize)
                    .clamp(1, READ_MAX);
                let shown: Vec<String> = room
                    .messages
                    .iter()
                    .skip(room.messages.len().saturating_sub(limit))
                    .map(|message| format!("#{} {}", message.seq, line_of(message)))
                    .collect();
                if own {
                    self.rooms().change(&room.id, |record| {
                        record.seen.insert(bot.id.clone(), record.last_seq);
                    });
                }
                if shown.is_empty() {
                    return Ok(format!("Nothing was posted in {} yet.", room.name));
                }
                Ok(shown.join("\n"))
            }
            "post" => {
                let text = post_text(args.text.as_deref())?;
                let said = match (&bot.device, own) {
                    (Some(_), _) => Said::Remote,
                    (None, true) => Said::During,
                    (None, false) if self.speaks_for_a_group(&bot.id, caller) => Said::Elsewhere,
                    (None, false) => Said::Unasked,
                };
                let handed = self.member_post(&room.id, &bot, text, None, said)?;
                Ok(match handed.len() {
                    0 if said == Said::Elsewhere => format!(
                        "Posted in {}. A post from another group's question asks nobody.",
                        room.name
                    ),
                    0 => format!("Posted in {}.", room.name),
                    _ => format!(
                        "Posted in {}; asked {} to answer.",
                        room.name,
                        handed
                            .iter()
                            .map(|member| member.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                })
            }
            other => fail(format!("momo_room has no action {other}.")),
        }
    }

    /// Whether the chat `caller` of this computer's bot answers for a group: a room chat (whether or not that group is
    /// still there), one without a file to tell by, or the home chat while the turn a paired device's group asked runs.
    fn speaks_for_a_group(&self, bot: &str, caller: &ControlTab) -> bool {
        let Some(path) = caller.session_path.as_deref() else {
            return true;
        };
        let (room_chat, home) = {
            let bots = self.bots();
            let Some(bot) = bots.find(bot) else {
                return true;
            };
            (bot.is_room_chat(path), bot.home.as_deref() == Some(path))
        };
        room_chat || home && self.across().hands_off(bot, caller.last_run.as_ref())
    }

    /// `momo_room` on a group of a paired device: a post goes back to that device, which holds the room.
    async fn room_tool_away(&self, bot: &Member, asked: &AskedRoom, args: &RoomArgs) -> R<String> {
        match args.action.as_str() {
            "read" => fail(format!(
                "The group {} is on {}: each question to you brings its posts since you last answered.",
                asked.name, asked.device_name
            )),
            "post" => {
                let text = post_text(args.text.as_deref())?;
                let post = json!({
                    "room": asked.room,
                    "bot": bot.id,
                    "text": text,
                    "id": new_id("post"),
                });
                if !self.host.room_post_to(&asked.device, &post).await? {
                    return fail(format!(
                        "{} is not connected: post again once it is.",
                        asked.device_name
                    ));
                }
                Ok(format!(
                    "Posted in {} on {}.",
                    asked.name, asked.device_name
                ))
            }
            other => fail(format!("momo_room has no action {other}.")),
        }
    }

    /// A paired host's bot posted in one of this computer's groups (`host.bots.roomPost`, told by main as
    /// `botsRoomPost {device, room, bot, text, id}`): kept as that member's post, once by its id.
    pub async fn bots_room_post(&self, post: &Value) -> R<Value> {
        let text = |key: &str| post.get(key).and_then(Value::as_str).unwrap_or("");
        let Some(room) = self.rooms().find(text("room")).cloned() else {
            return fail("That group is gone.");
        };
        let Some(member) = self.room_members_of(&room).into_iter().find(|member| {
            member.id == text("bot") && member.device.as_deref() == Some(text("device"))
        }) else {
            return fail("That bot is not in the group.");
        };
        let body = post_text(Some(text("text")))?;
        let id = Some(text("id").to_owned()).filter(|id| !id.is_empty());
        self.member_post(&room.id, &member, body, id, Said::Remote)?;
        Ok(json!({ "posted": true }))
    }

    /// A paired device's group asks one of this computer's bots (`roomAsk {id, room, roomName, mailId, text}`): the
    /// question goes to the bot's home chat here as the device's own room would put it, and the bot's post to that
    /// room goes back to the device (`AskedRoom`). The same mail id asked again is handed over once.
    pub async fn room_ask_here(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let home = Self::message_home(&bot, Some(device), Some(device_name))?;
        let (room, name) = (text("room"), text("roomName"));
        if room.is_empty() || text("mailId").is_empty() {
            return fail("roomAsk needs room and mailId.");
        }
        let tab = self.chat_tab(home);
        let busy = tab.as_ref().is_some_and(|tab| tab.busy || goes_on(tab));
        self.across().remember(AskedRoom {
            turns: 1 + u8::from(busy),
            own: !busy,
            last: tab.and_then(|tab| tab.last_run),
            bot: bot.id.clone(),
            room: room.to_owned(),
            name: name.to_owned(),
            device: device.to_owned(),
            device_name: device_name.to_owned(),
        });
        let from = format!("the group {name} on {device_name}");
        let mut mail = room_mail(text("mailId"), &from, text("text"), self.now());
        mail.instruction = Some(format!(
            "Answer in the room with momo_room {{\"action\":\"post\",\"room\":\"{room}\",\"text\":…}}; post nothing when you have nothing to add."
        ));
        self.mail_session(home, mail, true).await;
        Ok(json!({ "asked": true }))
    }

    /// A paired device stopped its group (`roomAskStop {id, room, mailId}`): a question still waiting here is withdrawn,
    /// and the home chat's turn stops only while it is the one that question went into.
    pub async fn room_ask_stop(&self, request: &Value) -> R<Value> {
        let text = |key: &str| request.get(key).and_then(Value::as_str).unwrap_or("");
        let bot = self.bot_named(text("id"))?;
        let _ = self.host.fresh().await;
        if let Some(home) = bot.home.as_deref() {
            let waits = self
                .host
                .outbox()
                .filter(|outbox| outbox.holds(text("mailId")));
            if let Some(outbox) = waits {
                outbox.discard(text("mailId"));
                return Ok(json!({ "stopped": true }));
            }
            let last = self.chat_tab(home).and_then(|tab| tab.last_run);
            let started = self
                .across()
                .started_by(&bot.id, text("room"), last.as_ref());
            if started {
                self.stop_chat(home).await;
            }
        }
        Ok(json!({ "stopped": true }))
    }
}

/// A post's text, trimmed: refused when empty or past `POST_MAX`.
fn post_text(text: Option<&str>) -> R<&str> {
    let text = text.map(str::trim).unwrap_or("");
    if text.is_empty() {
        return fail("post needs text.");
    }
    if text.chars().count() > POST_MAX {
        return fail(format!("A post is at most {POST_MAX} characters."));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_brings_the_room_since_the_chat_last_read_it() {
        let member = |id: &str, name: &str| Member {
            id: id.into(),
            name: name.into(),
            device: None,
            role: (id == "b2").then(|| "Reviews changes.".into()),
        };
        let members = [member("b1", "Ada"), member("b2", "Bo")];
        let mut room = RoomRecord {
            id: "r".into(),
            name: "Team".into(),
            ..RoomRecord::default()
        };
        for (author, name, text) in [
            ("owner", "", "Plans?"),
            ("b1", "Ada", "Mine."),
            ("b2", "Bo", "His."),
            ("owner", "", "And now?"),
        ] {
            room.post(RoomMessage {
                author: author.into(),
                name: name.into(),
                text: text.into(),
                ..RoomMessage::default()
            });
        }
        let ask = |room: &RoomRecord, chat| ask_text(room, 4, &members[0], &members, chat).unwrap();
        // A chat made for the room starts with who is in it and everything said, its own words too.
        let first = ask(&room, true);
        assert!(first.starts_with("In the group “Team” (room r), Owner: And now?"));
        assert!(first.contains("Members:\n- Ada (you)\n- Bo: Reviews changes.\n\nEarlier"));
        assert!(first.contains("Owner: Plans?\nAda: Mine.\nBo: His."));
        // Later: only what it has not read, never its own.
        room.seen.insert("b1".into(), 1);
        let next = ask(&room, true);
        assert!(!next.contains("Plans?") && !next.contains("Mine."));
        assert!(next.ends_with("since you last read it:\nBo: His."));
        room.seen.insert("b1".into(), 3);
        assert!(!ask(&room, true).contains("Earlier"));
        // The leader is told who does what and how to share it out; the others only who leads.
        room.reply_mode = "bot:b1".into();
        let leader = ask(&room, true);
        assert!(leader.contains("- Ada (you, leads)\n- Bo: Reviews changes.\nYou lead:"));
        assert!(leader.ends_with("ask it to end with @Ada."), "{leader}");
        let other = ask_text(&room, 4, &members[1], &members, true).unwrap();
        assert!(
            other.contains("- Ada (leads)\n- Bo (you): Reviews") && !other.contains("You lead")
        );
        assert!(ask_text(&room, 9, &members[0], &members, true).is_none());
    }

    #[test]
    fn the_context_keeps_the_newest_lines_that_fit() {
        let lines: Vec<String> = (0..10)
            .map(|n| format!("{n}{}", "x".repeat(5_000)))
            .collect();
        let kept = fit(lines);
        assert!(
            kept.starts_with('6') && kept.ends_with('x'),
            "{}",
            &kept[..2]
        );
        assert_eq!(kept.lines().count(), 4);
    }
}
