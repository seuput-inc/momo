//! Bot groups and their rooms (Orca's bot groups, `BotGroupChat.tsx`, `BotGroupReplyPicker.tsx`,
//! `BotGroupMembersDialog.tsx`, `shared/bots/bot-group.ts`, re-implemented; control-tools.md › Bots, items and rooms).
//!
//! - A bot chat can create a group and invite one member at a time (`membership`).
//! - The owner makes a group of bots (`roomCreate {name, bots, replyMode?}`), changes any of these
//!   (`roomUpdate {id, …}`) and deletes it (`roomDelete`): the bots and their chats stay. A bot is in one group at most.
//! - The owner's post (`roomPost {id, text, messageId, attachments?}`; a repeat of one message id posts once; its files:
//!   `room_files.rs`) asks exactly the members it @mentions, everyone on `@all` / `@전체`, and with no mention who the
//!   reply mode names (`rules::rooms`). They are asked together, each in its own chat for the room (`room_runs.rs`),
//!   with the room's posts since that chat last read it (`CONTEXT_MAX` characters, the oldest dropped first).
//! - A member can post its answer to the owner with `momo_room` and hand off in its final words. A member it
//!   @mentions is asked next, once per caller after one owner post (`rules::rooms::Chain`), so bots never call each
//!   other forever. One that asks nobody goes to the group's leader, whose own goes to the owner alone.
//! - A member's question to the owner on one of its items goes to the group's leader first (`room_reviews.rs`).
//! - Stop (`roomStop {id, bot?}`) stops active queues. Only `{id, bot, seq}` cancels a saved question.

mod board;
mod folders;
mod membership;
pub(super) mod owner_folders;

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::host::Deadline;
use super::super::types::{ControlTab, RoomArgs};
use super::bots::new_id;
use super::bots_share::Across;
use super::capabilities;
use super::room_files::file_line;
use super::room_reviews::review_words;
use super::room_runs::{
    MemberPost, RoomAsk, Said, asked_by, available_members, goes_on, omission_notice,
};
use super::room_ui::RoomUi;
use crate::agentctl::journal::bots::{BotRecord, specialty};
use crate::agentctl::journal::rooms::{
    FILES_MAX, MEMBERS_MAX, RoomFile, RoomMessage, RoomRecord, Rooms,
};
use crate::agentctl::rules::mail::{Mail, MailKind, in_mail};
use crate::agentctl::rules::rooms::{leader, mentions, repliers};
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
#[derive(Clone, Debug, Serialize)]
pub(super) struct Member {
    pub id: String,
    pub name: String,
    pub device: Option<String>,
    pub offline: bool,
    /// What it is for, in one line (`SOUL.md`'s first paragraph).
    pub role: Option<String>,
    pub access: String,
}

/// A member's destination, independent of any question or answer still held for that group.
struct AwayGroup {
    room: String,
    name: String,
    device: String,
    device_name: String,
    confirms_posts: bool,
}

fn away_groups(across: &Across, bot: &Member) -> Vec<AwayGroup> {
    if bot.device.is_some() {
        return Vec::new();
    }
    let shared = across
        .copies
        .rooms_of(&bot.id)
        .filter_map(|(device, host, room)| {
            Some(AwayGroup {
                room: room["id"].as_str()?.into(),
                name: room["name"].as_str()?.into(),
                device: device.into(),
                device_name: host.into(),
                confirms_posts: room["memberPostReceipt"] == true,
            })
        });
    // Older peers only name their groups with a question. Never let a past question
    // override a shared roster that no longer includes this member.
    let legacy = across
        .asked
        .iter()
        .filter(|asked| {
            asked.bot == bot.id
                && across
                    .copies
                    .host(&asked.device)
                    .is_none_or(|host| host.rooms.is_none())
        })
        .map(|asked| AwayGroup {
            room: asked.room.clone(),
            name: asked.name.clone(),
            device: asked.device.clone(),
            device_name: asked.device_name.clone(),
            confirms_posts: false,
        });
    shared.chain(legacy).collect()
}

pub(super) fn version(data: impl Serialize) -> String {
    crate::sha256_hex(&serde_json::to_vec(&data).expect("room context"))
}

// Never send the permission lists themselves to another computer or the model.
fn access(bot: &BotRecord) -> String {
    version((
        bot.paused,
        bot.moving.is_some(),
        bot.auto_approve,
        &bot.chat_approval,
        &bot.host_mcp,
        &bot.skill_projects,
    ))
}

impl Member {
    fn local(bot: &BotRecord) -> Member {
        Member {
            id: bot.id.clone(),
            name: bot.name.clone(),
            device: None,
            offline: false,
            role: specialty(Path::new(&bot.folder)),
            access: access(bot),
        }
    }

    fn remote(device: &str, bot: &Value) -> Option<Member> {
        let text = |key: &str| bot.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(Member {
            id: text("id")?,
            name: text("name")?,
            device: Some(device.to_owned()),
            offline: false,
            role: text("specialty").filter(|role| !role.is_empty()),
            access: version((&bot["paused"], &bot["autoApprove"], &bot["chatApproval"])),
        })
    }
}

/// Where the reader of a post finds a file of it; None: not on its computer.
pub(super) type Place<'a> = &'a (dyn Fn(&RoomFile) -> Option<String> + Sync);

/// A post as one line of the room's history, with a line for each of its files.
fn line_of(message: &RoomMessage, place: Place<'_>) -> String {
    let who = if message.author == "owner" {
        "Owner"
    } else {
        message.name.as_str()
    };
    let text = if message.text.is_empty() && !message.ui_messages.is_empty() {
        "(shared a card)"
    } else if message.text.is_empty() {
        "(no text)"
    } else {
        message.text.as_str()
    };
    let mut line = format!("{who}: {text}");
    for file in &message.attachments {
        line.push('\n');
        line.push_str(&file_line(file, place(file).as_deref()));
    }
    line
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
    let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
    let lead = leader(&room.reply_mode, &ids).map(|at| ids[at]);
    let leads = |member: &Member| lead == Some(member.id.as_str());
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
    if leads(bot) && members.len() > 1 {
        lines.push(
            "You lead: do your own part and send work that fits another member's role in a separate message \
             starting with @Name. A member's answer, and anything else it posts without an @name, \
             comes to you by itself. What you post without an @name is for the owner and asks nobody."
                .to_owned(),
        );
    } else if let Some(lead) = members
        .iter()
        .find(|member| leads(member) && member.id != bot.id)
    {
        lines.push(format!(
            "What you post without an @name goes to {}, who leads, by itself.",
            lead.name
        ));
    }
    lines.join("\n")
}

/// Keep the complete question in the outbox. Only the live receiver knows
/// whether the previous question actually reached this model context.
pub(super) struct Question {
    pub text: String,
    pub roster: Roster,
    pub open: Vec<Member>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Roster {
    start: usize,
    end: usize,
    version: String,
    previous: Option<String>,
}

impl Roster {
    /// Bind the assembler's UTF-8 range to the escaped, wrapped mail. Never
    /// locate a roster by looking for a heading in the owner's words.
    pub(super) fn attach(
        mut self,
        mail: &Mail,
        content: &str,
        details: &mut Value,
        remote: Option<(&str, &BotRecord)>,
    ) {
        let Some(body) = mail.text.get(self.start..self.end) else {
            return;
        };
        let Some((header, _)) = content.split_once(">\n") else {
            return;
        };
        if !body.starts_with("Members:\n- ") || !mail.text[..self.start].ends_with("\n\n") {
            return;
        }
        let body = in_mail(body);
        self.start = header.len() + 2 + in_mail(&mail.text[..self.start]).len();
        self.end = self.start + body.len();
        if content.get(self.start..self.end) != Some(body.as_str()) {
            return;
        }
        // A paired host knows grants that are deliberately absent from its public feed.
        let host = remote.map(|(device, bot)| (device, &bot.id, access(bot)));
        self.version = version((&self.version, &body, host));
        details["roomRoster"] = json!(self);
    }
}

/// The immediate predecessor only. In particular, do not skip a failed
/// question to find an older successful one, even if `seen` still names it.
fn previous_question(room: &RoomRecord, seq: u64, bot: &str) -> Option<String> {
    let (before, turn) = room
        .messages
        .iter()
        .rev()
        .filter(|m| m.seq < seq)
        .find_map(|m| {
            m.turns
                .iter()
                .find(|turn| turn.bot == bot && turn.carried_by.is_none())
                .map(|turn| (m.seq, turn))
        })?;
    (turn.delivered
        && matches!(turn.state.as_str(), "replied" | "passed")
        && room.seen.get(bot).is_some_and(|seen| *seen >= before))
    .then(|| RoomAsk::new(&room.id, before, turn).mail_id())
}

/// What a member is told with the question of post `seq`: the post, who is in the group
/// and the room since it last read it. None once the room no longer keeps the post. The first
/// question also brings the member's own earlier posts, which a chat made anew never saw. `place`: where its files are
/// for this member.
pub(super) fn ask_text(
    room: &RoomRecord,
    seq: u64,
    bot: &Member,
    members: &[Member],
    place: Place<'_>,
) -> Option<Question> {
    let post = room.messages.iter().find(|message| message.seq == seq)?;
    let seen = room.seen.get(&bot.id).copied();
    let along: Vec<&RoomMessage> = room.carried(&bot.id, seq).collect();
    let last = along.last().map_or(seq, |message| message.seq.max(seq));
    let before: Vec<&RoomMessage> = room
        .messages
        .iter()
        .filter(|message| {
            message.seq > seen.unwrap_or(0)
                && message.seq < last
                && message.seq != seq
                && !along.iter().any(|post| post.seq == message.seq)
                && (seen.is_none() || message.author != bot.id)
                && message.relay.is_none()
                && RoomUi::show_post(message)
        })
        .collect();
    // An owner's post can overtake others. They are context here, and a question of their own after it.
    let waits = before.iter().any(|message| {
        let mut turns = message.turns.iter();
        turns.any(|turn| turn.bot == bot.id && turn.open())
    });
    let earlier = fit(before
        .into_iter()
        .map(|message| line_of(message, place))
        .collect());
    let mut text = format!(
        "In the group “{}” (room {}), {}\n\n",
        room.name,
        room.id,
        if post.turns.iter().any(|turn| turn.followup.is_some()) {
            "follow up on earlier work.".to_owned()
        } else {
            line_of(post, place)
        }
    );
    let start = text.len();
    text.push_str(&roster(room, bot, members));
    let open = available_members(room, seq, bot, members);
    let roster = Roster {
        start,
        end: text.len(),
        version: version((
            &room.id,
            &room.name,
            &room.reply_mode,
            &room.members,
            &bot.id,
            members,
            open.iter().map(|m| &m.id).collect::<Vec<_>>(),
        )),
        previous: previous_question(room, seq, &bot.id),
    };
    if let Some(notice) = omission_notice(room, &bot.id) {
        text.push_str(&notice);
    }
    if let Some(told) = review_words(room, post, bot) {
        text.push_str(&format!("\n\n{told}"));
    }
    let began: Vec<String> = room
        .question_files(seq, &bot.id)
        .into_iter()
        .filter(|file| !post.attachments.contains(file))
        .map(|file| file_line(file, place(file).as_deref()))
        .collect();
    if !began.is_empty() {
        text.push_str(&format!(
            "\n\nThe owner's post this began with came with:\n{}",
            began.join("\n")
        ));
    }
    if !along.is_empty() {
        let lines: Vec<String> = along
            .into_iter()
            .map(|message| line_of(message, place))
            .collect();
        text.push_str(&format!(
            "\n\nThese posts wait for you too. This turn answers them together with the one above:\n{}",
            lines.join("\n")
        ));
    }
    if !earlier.is_empty() {
        text.push_str(&format!(
            "\n\nEarlier in the room since you last read it:\n{earlier}"
        ));
    }
    if waits {
        text.push_str(
            "\n\nEarlier posts that asked you come to you again right after this turn. \
             Use them as context and answer only the first post now.",
        );
    }
    Some(Question { text, roster, open })
}

/// A group's question to a member: a mail that starts a turn.
pub(super) fn room_mail(id: &str, from: &str, text: &str, now: f64) -> Mail {
    Mail::new(id, "momo", from, "", MailKind::Question, text, now)
}

/// The code of a change to a group that was deleted meanwhile.
pub(super) const GONE: &str = "room_gone";

/// Refuses the owner's change with a `code` the page has its own words for (`ipcError.<code>`).
pub(super) fn refuse<T>(code: &str, message: impl Into<String>) -> R<T> {
    Err(Fail::Other {
        message: message.into(),
        code: Some(code.to_owned()),
    })
}

fn group_name(name: &str) -> R<&str> {
    let name = name.trim();
    if name.chars().count() > NAME_MAX {
        return fail(format!("A group's name is at most {NAME_MAX} characters."));
    }
    Ok(name)
}

fn check_name(rooms: &Rooms, name: &str, except: &str) -> R<()> {
    if name.is_empty() {
        return fail("A group needs a name.");
    }
    let key = name.to_lowercase();
    if rooms
        .all()
        .iter()
        .any(|room| room.id != except && room.name.to_lowercase() == key)
    {
        return refuse(
            "room_name_taken",
            format!("There is already a group named \"{name}\"."),
        );
    }
    Ok(())
}

fn check_size(count: usize) -> R<()> {
    if count == 0 {
        return refuse("room_needs_bot", "A group needs at least one bot.");
    }
    if count > MEMBERS_MAX {
        return refuse(
            "room_full",
            format!("A group holds up to {MEMBERS_MAX} bots."),
        );
    }
    Ok(())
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
    /// The bots `keys` name (ids or names), each once: this computer's, or a paired host's from its copy. The group
    /// lives here whichever computers its bots are on, also when none is this one. Refused when one is unknown or there
    /// are too many. One the group `has` that no computer lists any more (unpaired, or deleted there) leaves it.
    fn room_members(&self, keys: &[Value], has: &[String]) -> R<Vec<String>> {
        let mut members: Vec<String> = Vec::new();
        for key in keys.iter().filter_map(Value::as_str) {
            let found = self.bots().find(key).map(|bot| bot.id.clone());
            let found = found.or_else(|| {
                let (_, bot) = self.across().copies.bot(key)?;
                bot.get("id")?.as_str().map(str::to_owned)
            });
            let Some(id) = found else {
                if has.iter().any(|member| member == key) {
                    continue;
                }
                return refuse("room_bot_unknown", format!("No bot \"{key}\"."));
            };
            if !members.contains(&id) {
                members.push(id);
            }
        }
        check_size(members.len())?;
        Ok(members)
    }

    /// The editor and the bot tool both create a group from resolved, distinct bot ids.
    fn create_room(&self, name: String, members: Vec<String>, mode: Option<String>) -> R<String> {
        check_size(members.len())?;
        let reply_mode = mode_of(mode, &members)?.unwrap_or_else(|| format!("bot:{}", members[0]));
        let made = new_id("room");
        {
            let mut rooms = self.rooms_for(None, "", &members)?;
            check_name(&rooms, &name, "")?;
            if !rooms.add(RoomRecord {
                id: made.clone(),
                name,
                members,
                reply_mode,
                created_at: iso(self.now().max(0.0) as u64),
                owner_seen: Some(0),
                ..RoomRecord::default()
            }) {
                return fail("The group journal could not be read. No group was created.");
            }
        }
        self.review_questions();
        self.bots_changed();
        Ok(made)
    }

    /// The owner's change to a group of this computer (`BotsRequest` `roomCreate`, `roomUpdate`, `roomDelete`,
    /// `roomPost`, `roomStop`, `roomSeen`); a new group's id. `from`: the paired device id for upload and folder receipts.
    pub(super) async fn owner_room(
        &self,
        request: &Value,
        from: Option<&str>,
    ) -> R<Option<String>> {
        let text = |key: &str| {
            request
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        let id = text("id").unwrap_or_default();
        self.room_writable(&id)?;
        let name = group_name(request["name"].as_str().unwrap_or_default())?;
        let name = (!name.is_empty()).then(|| name.to_owned());
        match request.get("action").and_then(Value::as_str).unwrap_or("") {
            "roomCreate" => {
                let name = name.unwrap_or_default();
                check_name(&self.rooms(), &name, "")?;
                let keys = request
                    .get("bots")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let members = self.room_members(&keys, &[])?;
                return self.create_room(name, members, text("replyMode")).map(Some);
            }
            "roomUpdate" => {
                let Some(room) = self.rooms().find(&id).cloned() else {
                    return refuse(GONE, "That group is gone.");
                };
                if let Some(name) = &name {
                    check_name(&self.rooms(), name, &room.id)?;
                }
                let members = match request.get("bots").and_then(Value::as_array) {
                    Some(keys) => Some(self.room_members(keys, &room.members)?),
                    None => None,
                };
                if let Some(members) = &members {
                    self.free_for(None, &room.id, members)?;
                }
                let mode = mode_of(text("replyMode"), members.as_ref().unwrap_or(&room.members))?;
                let leaving: Vec<String> = members.as_ref().map_or_else(Vec::new, |members| {
                    let gone = room.members.iter().filter(|bot| !members.contains(bot));
                    gone.cloned().collect()
                });
                for bot in &leaving {
                    self.stop_turns(&room, Some(bot)).await;
                }
                // Another change may have taken one of them during the stop.
                let mut rooms =
                    self.rooms_for(None, &room.id, members.as_deref().unwrap_or_default())?;
                if let Some(name) = &name {
                    check_name(&rooms, name, &room.id)?;
                }
                rooms.change(&room.id, |record| {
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
                });
                drop(rooms);
                self.review_questions();
            }
            "roomDelete" => {
                let Some(room) = self.rooms().find(&id).cloned() else {
                    return refuse(GONE, "That group is gone.");
                };
                self.stop_turns(&room, None).await;
                self.rooms().remove(&room.id);
            }
            "roomPost" => {
                if !self
                    .room_post(&id, text("messageId"), request, from)
                    .await?
                {
                    return Ok(None);
                }
            }
            // The owner read the room up to `seq`, on this device or another: read is read on all of them.
            "roomSeen" => {
                let Some(seq) = request["seq"].as_u64() else {
                    return fail("roomSeen needs seq.");
                };
                let room_id = {
                    let mut rooms = self.rooms();
                    let Some(room) = rooms.find(&id) else {
                        return refuse(GONE, "That group is gone.");
                    };
                    if !room.unread(seq) {
                        return Ok(None);
                    }
                    let room_id = room.id.clone();
                    rooms.change(&room_id, |record| record.read_to(seq));
                    room_id
                };
                self.room_seen_changed(&room_id);
                return Ok(None);
            }
            "roomStop" => {
                let saved = match request.get("seq") {
                    None => None,
                    Some(seq) => Some(
                        seq.as_u64()
                            .ok_or_else(|| Fail::Tool("Invalid question number.".into()))?,
                    ),
                };
                self.room_stop(&id, text("bot").as_deref(), saved).await?;
            }
            "roomRetry" => self.retry_room_start(request)?,
            other => return fail(format!("bots: no action {other}")),
        }
        self.bots_changed();
        Ok(None)
    }

    /// A retry is scoped to one original member and post. A second click or a repeated
    /// wire request sees the committed turn and cannot create another question.
    pub(super) fn retry_member(&self, room: &RoomRecord, request: &Value) -> R<Option<Member>> {
        let Some(seq) = request["seq"].as_u64() else {
            return fail("Select the failed message.");
        };
        let bot = request["bot"].as_str().unwrap_or("");
        let Some(message) = room.messages.iter().find(|message| message.seq == seq) else {
            return fail("The group no longer has that message.");
        };
        let Some(turn) = message.turns.iter().find(|turn| turn.bot == bot) else {
            return fail("Select the member whose turn failed.");
        };
        if turn.owner_retry {
            return Ok(None);
        }
        if message.review.is_some() || !turn.can_retry_start() {
            return fail("That message cannot be retried.");
        }
        self.room_members_of(room)
            .into_iter()
            .find(|member| member.id == bot)
            .map(Some)
            .ok_or_else(|| Fail::Tool("That member left the group.".into()))
    }

    fn retry_room_start(&self, request: &Value) -> R<()> {
        let id = request["id"].as_str().unwrap_or("");
        let Some(room) = self.rooms().find(id).cloned() else {
            return refuse(GONE, "That group is gone.");
        };
        let Some(member) = self.retry_member(&room, request)? else {
            return Ok(());
        };
        let at = iso(self.now().max(0.0) as u64);
        let mut asked = false;
        self.rooms().change(&room.id, |room| {
            if !room.members.contains(&member.id) {
                return;
            }
            let post = room
                .messages
                .iter_mut()
                .find(|post| request["seq"] == post.seq);
            let Some(turn) = post
                .and_then(|post| post.turns.iter_mut().find(|t| t.bot == member.id))
                .filter(|turn| turn.can_retry_start())
            else {
                return;
            };
            turn.owner_retry = true;
            turn.error = None;
            turn.at = at;
            turn.state = "asked".into();
            turn.delivered = false;
            turn.retried = false;
            turn.restored = false;
            turn.offline = member.offline;
            asked = true;
        });
        if asked {
            self.room_ask_all(&room.id, &[member]);
        }
        Ok(())
    }

    /// The members the owner's words `text` ask in `room`: those they mention, else who the reply mode names.
    pub(super) fn asked_members(&self, room: &RoomRecord, text: &str) -> Vec<Member> {
        let members = self.room_members_of(room);
        let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
        let names: Vec<&str> = members.iter().map(|member| member.name.as_str()).collect();
        repliers(&room.reply_mode, &ids, &mentions(text, &names))
            .into_iter()
            .map(|index| members[index].clone())
            .collect()
    }

    /// The owner's post: kept, with its files (`request`), then each member it names, or the reply mode does, is asked.
    async fn room_post(
        &self,
        id: &str,
        message_id: Option<String>,
        request: &Value,
        from: Option<&str>,
    ) -> R<bool> {
        let text = owner_post(request)?;
        let Some(room_id) = self.rooms().find(id).map(|room| room.id.clone()) else {
            return refuse(GONE, "That group is gone.");
        };
        let folders = request.get("folders").is_some();
        if folders && (room_id != id || message_id.is_none()) {
            return fail("Missing group folder destination.");
        }
        // Only one request may take these uploads. A retry can arrive after the move
        // but before the post exists. Never hold the journal across an await.
        let _posting = match &message_id {
            Some(id) => Some(self.room_post_gate(&room_id, id).lock_owned().await),
            None => None,
        };
        let room = {
            let rooms = self.rooms();
            let Some(room) = rooms.find(&room_id) else {
                return refuse(GONE, "That group is gone.");
            };
            if let Some(id) = &message_id
                && room.has_post(id)
            {
                let old = room
                    .messages
                    .iter()
                    .find(|post| post.id == *id)
                    .and_then(|post| post.member_files.as_ref());
                if folders != old.is_some()
                    || old.is_some_and(|files| {
                        files.owner.is_none()
                            || files.request != owner_folders::fingerprint(request, from)
                    })
                {
                    return fail("This message id already belongs to a different post.");
                }
                return Ok(false);
            }
            room.clone()
        };
        // Only the owner posts here. The peer identifies uploads and folder receipts.
        let asked = self.asked_members(&room, text);
        let member_files = if folders {
            Some(self.owner_post_folders(request, from, &asked).await?)
        } else {
            None
        };
        let attachments = self.take_room_files(&room.id, request).await?;
        let current = self.asked_members(&room, text);
        if folders
            && (self.owner_folder_plan(request, from)?["plan"] != request["folderPlan"]
                || version(&asked) != version(&current))
        {
            return fail("The group changed before posting the folders.");
        }
        let asked = current;
        let now = self.now();
        let message = RoomMessage {
            id: message_id.unwrap_or_else(|| new_id("post")),
            at: iso(now.max(0.0) as u64),
            author: "owner".to_owned(),
            text: text.to_owned(),
            attachments,
            member_files,
            ..RoomMessage::default()
        };
        self.room_ask(&room, message, asked)
    }

    /// The room's members, in member order: this computer's bots, and a paired host's from the copy kept of it.
    pub(super) fn room_members_of(&self, room: &RoomRecord) -> Vec<Member> {
        room.members
            .iter()
            .filter_map(|member| {
                let local = self.bots().find(member).map(Member::local);
                local.or_else(|| {
                    let across = self.across();
                    let (device, bot) = across.copies.bot(member)?;
                    let mut member = Member::remote(&device, &bot)?;
                    member.offline = !across.copies.host(&device)?.online;
                    Some(member)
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

    /// Transfers start on the group's computer. A local member can only request a move of
    /// its own group. Full control also lets a main chat request one, never approve it.
    pub(super) fn transfer_room_for(&self, caller: &ControlTab, key: &str) -> R<RoomRecord> {
        if self.turn_scope_of(caller).is_some() {
            return fail("Request a group transfer in a current local chat.");
        }
        let room = if let Some(bot) = self.bot_of_folder(&caller.cwd) {
            self.room_author(caller, &Member::local(&bot))?;
            let (group, _) = self.member_group(Some(key), &bot.id)?;
            if group.device().is_some() {
                return fail("Request the transfer on the computer that owns the group.");
            }
            self.rooms()
                .find(&group.id)
                .filter(|room| room.id == group.id && room.members.contains(&bot.id))
                .cloned()
        } else {
            let state = self.host.state();
            if !state.full_enabled
                || state.parent_of(&caller.tab_id).is_some()
                || state
                    .tabs
                    .iter()
                    .any(|tab| tab.tab_id == caller.tab_id && tab.opened_by_session.is_some())
                || !self.current_room_author(&state, caller, None)
            {
                return fail("Use a member's chat or a local main chat with full control.");
            }
            self.rooms().find(key).cloned()
        }
        .ok_or_else(|| Fail::Tool("No such local group.".into()))?;
        self.room_writable(&room.id)?;
        Ok(room)
    }

    /// `momo_room`: a bot's chat creates a group, invites members, lists its groups, reads and posts.
    /// A paired host's chat this computer holds is that bot's chat here (its copy names the folder).
    /// A reply to a paired group's question (`roomAsk`) goes back to that device.
    pub async fn room_tool(&self, caller: &ControlTab, args: RoomArgs) -> R<String> {
        if matches!(args.action.as_str(), "preview" | "apply") {
            if capabilities::approval(self, caller).await == crate::agent::ApprovalMode::ReadOnly {
                return fail("A read-only session cannot request a group transfer.");
            }
            let room = self.transfer_room_for(caller, args.room.as_deref().unwrap_or_default())?;
            return Box::pin(self.agent_room_transfer(caller, &room, &args)).await;
        }
        let member = match caller.device.as_deref() {
            Some(device) => {
                let bot = self.across().copies.bot_in_folder(device, &caller.cwd);
                bot.and_then(|bot| Member::remote(device, &bot))
            }
            None => self.bot_of_folder(&caller.cwd).map(|bot| {
                self.across().follow(&bot);
                Member::local(&bot)
            }),
        };
        let Some(bot) = member else {
            return fail("momo_room works in a bot's chat");
        };
        let attached = args
            .attachments
            .as_ref()
            .is_some_and(|list| !list.is_empty());
        if args.has_visual() && attached {
            return fail("Post pictures and cards separately from member folders.");
        }
        if (attached || args.has_visual() || args.request_id.is_some()) && args.action != "post" {
            return fail("Only a group post can carry attachments or a request id.");
        }
        if matches!(args.action.as_str(), "create" | "invite") {
            return self.room_membership(caller, &bot, &args).await;
        }
        let rooms: Vec<RoomRecord> = self
            .rooms()
            .all()
            .iter()
            .filter(|room| room.members.contains(&bot.id))
            .cloned()
            .collect();
        let away = away_groups(&self.across(), &bot);
        if args.action == "list" {
            let mut lines: Vec<String> = rooms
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
                        room.messages
                            .iter()
                            .filter(|post| RoomUi::show_post(post))
                            .count()
                    )
                })
                .collect();
            for group in away {
                lines.push(format!(
                    "- {} (room {}): on {}. Each question brings its posts.",
                    group.name, group.room, group.device_name
                ));
            }
            if lines.is_empty() {
                return Ok("You are in no group.".to_owned());
            }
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
        let lower = key.to_lowercase();
        let by_id = rooms.iter().any(|r| r.id == key) || away.iter().any(|r| r.room == key);
        let matches = |id: &str, name: &str| {
            if by_id {
                id == key
            } else {
                name.to_lowercase() == lower
            }
        };
        let mut local = rooms.into_iter().filter(|r| matches(&r.id, &r.name));
        let mut remote = away.into_iter().filter(|r| matches(&r.room, &r.name));
        let room = local.next();
        let group = remote.next();
        if room.is_some() && group.is_some() || local.next().is_some() || remote.next().is_some() {
            return fail("Several groups match. Use a unique room id or group name.");
        }
        let Some(room) = room else {
            if let Some(group) = group {
                if attached {
                    return self.post_folders_away(&bot, caller, &group, &args).await;
                }
                return self.room_tool_away(&bot, caller, &group, &args).await;
            }
            return fail(format!(
                "You are in no group \"{key}\". momo_room {{\"action\":\"list\"}} lists yours."
            ));
        };
        self.room_writable(&room.id)?;
        // The chat it answers this room in, or another of the bot's.
        let own =
            caller.session_path.is_some() && self.room_chat(&room, &bot.id) == caller.session_path;
        match args.action.as_str() {
            "read" => {
                let limit = args
                    .limit
                    .map_or(READ_DEFAULT, |limit| limit as usize)
                    .clamp(1, READ_MAX);
                let place = |file: &RoomFile| match bot.device {
                    None => self.room_file_path(file),
                    Some(_) => None,
                };
                let mut shown: Vec<String> = room
                    .messages
                    .iter()
                    .rev()
                    .filter(|post| post.relay.is_none())
                    .filter(|post| RoomUi::show_post(post))
                    .take(limit)
                    .map(|message| format!("#{} {}", message.seq, line_of(message, &place)))
                    .collect();
                shown.reverse();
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
                let text = args.member_text()?;
                let said = match (&bot.device, own) {
                    (_, true) => Said::During,
                    (Some(device), false) => self.said_by_remote(&room, device, caller),
                    (None, false) if self.speaks_for_a_group(&bot.id, caller) => Said::Elsewhere,
                    (None, false) => Said::Unasked,
                };
                let (said, mut post) = if attached {
                    self.local_folder_post(&room, caller, &bot, said, &args)
                        .await?
                } else {
                    (said, MemberPost::default())
                };
                let mut ui = if args.has_visual() {
                    if said == Said::Elsewhere {
                        return fail("Post cards only from this group's own chat or Home.");
                    }
                    post.id = args.visual_id(&room.id, &bot, caller);
                    self.direct_room_ui(caller, &args).await?
                } else if own
                    && let Some((ask, _)) = self.room_current(&room, &bot.id)
                    && let Some(turn) = self.room_turn(&ask)
                    && !turn.posted
                {
                    let ui = self
                        .room_ui(
                            caller,
                            &ask.mail_id(),
                            &turn.pending_ui,
                            &turn.pending_layout,
                        )
                        .await;
                    if !self.room_still(&ask) {
                        return fail("That turn is over.");
                    }
                    ui
                } else {
                    RoomUi::default()
                };
                let text = ui.complete(text);
                post.ui = ui;
                let id = post.files.as_ref().and(post.id.clone());
                let handed = self.member_post(&room.id, &bot, &text, said, post)?;
                let mut answer = match handed.len() {
                    0 if said == Said::Elsewhere => format!(
                        "Posted in {}. A post from another group's question asks nobody.",
                        room.name
                    ),
                    0 if said == Said::During => self.room_receipt(&room, &bot),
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
                };
                if let Some(id) = id
                    && let Some(notice) =
                        self.local_folder_notice(&room.id, &id, &bot, caller).await
                {
                    answer.push('\n');
                    answer.push_str(&notice);
                }
                Ok(answer)
            }
            other => fail(format!("momo_room has no action {other}.")),
        }
    }

    /// After an unaddressed post, say what goes to the leader and how to finish this turn without a duplicate.
    fn room_receipt(&self, room: &RoomRecord, bot: &Member) -> String {
        let mut receipt = format!("Posted in {}.", room.name);
        let Some(room) = self.rooms().find(&room.id).cloned() else {
            return receipt;
        };
        let Some((ask, _)) = room.open_turns(Some(&bot.id)).find(|(_, turn)| turn.posted) else {
            return receipt;
        };
        let members = self.room_members_of(&room);
        let ids: Vec<&str> = members.iter().map(|member| member.id.as_str()).collect();
        if let Some(at) = leader(&room.reply_mode, &ids)
            && members[at].id != bot.id
        {
            receipt.push_str(&format!(
                " {} leads and gets your last post when the turn ends unless it asks another member.",
                members[at].name
            ));
        }
        if bot.device.is_none() && !available_members(&room, ask.seq, bot, &members).is_empty() {
            receipt.push_str(
                " To ask an available member, start your final reply with @Name and give only the task. Otherwise reply with NO_REPLY alone."
            );
        }
        receipt
    }

    /// Where a post of the chat `caller` comes from, a chat of paired host `device`'s bot that this computer holds and
    /// that is not its chat for the room: its home chat answers for a host from before those, once the room asked it
    /// anything. A chat for another group asks nobody here.
    fn said_by_remote(&self, room: &RoomRecord, device: &str, caller: &ControlTab) -> Said {
        let bot = self.across().copies.bot_in_folder(device, &caller.cwd);
        let (Some(bot), Some(path)) = (bot, caller.session_path.as_deref()) else {
            return Said::Elsewhere;
        };
        let id = bot["id"].as_str().unwrap_or("");
        let mut turns = room.messages.iter().flat_map(|post| &post.turns);
        let asked = turns.any(|turn| turn.bot == id);
        let room_chat = bot["roomChats"]
            .as_array()
            .is_some_and(|chats| chats.iter().any(|chat| chat == path));
        if room_chat {
            Said::Elsewhere
        } else if bot["home"] == path && !room.threads.contains_key(id) && asked {
            Said::Remote
        } else {
            Said::Unasked
        }
    }

    /// Whether the chat `caller` of this computer's bot answers for a group: a room chat (whether or not that group is
    /// still there), one without a file to tell by, or the chat a paired device's group asked, while that turn runs.
    fn speaks_for_a_group(&self, bot: &str, caller: &ControlTab) -> bool {
        let Some(path) = caller.session_path.as_deref() else {
            return true;
        };
        let room_chat = self
            .bots()
            .find(bot)
            .is_none_or(|bot| bot.is_room_chat(path));
        room_chat || self.across().hands_off(bot, path, caller.last_run.as_ref())
    }

    /// `momo_room` on a group of a paired device: a post goes back to that device, which holds the room, with the
    /// question it answers, or word that it answers none (`said`).
    async fn room_tool_away(
        &self,
        bot: &Member,
        caller: &ControlTab,
        group: &AwayGroup,
        args: &RoomArgs,
    ) -> R<String> {
        match args.action.as_str() {
            "read" => fail(format!(
                "The group {} is on {}: each question to you brings its posts since you last answered.",
                group.name, group.device_name
            )),
            "post" => {
                let text = args.member_text()?;
                // Only this question's chat can replay its calls. Home can send a fresh batch.
                let asked = self
                    .across()
                    .asked
                    .iter()
                    .find(|a| a.bot == bot.id && a.room == group.room && a.device == group.device)
                    .cloned();
                let first = asked.iter().flat_map(|a| &a.turns).find(|turn| {
                    turn.room_chat
                        && turn.sent
                        && !turn.stopped
                        && !turn.over
                        && !turn.posted
                        && caller.session_path.as_deref() == Some(&turn.chat)
                        && self.still_asked_in(&bot.id, &turn.chat, true)
                });
                let mut ui = if args.has_visual() {
                    if first.is_none()
                        && self.speaks_for_a_group(&bot.id, caller)
                        && !asked.iter().flat_map(|a| &a.turns).any(|t| {
                            t.room_chat && t.sent && caller.session_path.as_deref() == Some(&t.chat)
                        })
                    {
                        return fail("Post cards only from this group's own chat or Home.");
                    }
                    self.direct_room_ui(caller, args).await?
                } else if let Some(turn) = first {
                    self.room_ui(caller, &turn.mail, &turn.pending_ui, &turn.pending_layout)
                        .await
                } else {
                    RoomUi::default()
                };
                let mut post = json!({
                    "room": group.room,
                    "bot": bot.id,
                    "text": text,
                    "id": args.visual_id(&group.room,bot,caller).unwrap_or_else(||new_id("post")),
                });
                let direct = ui.direct;
                if ui.visible {
                    ui.complete(text);
                    let messages = json!(&ui.messages);
                    if let Some(receipts) = self
                        .send_room_pictures(&group.device, &group.room, &bot.id, &messages)
                        .await?
                    {
                        post["roomPictures"] = receipts;
                    }
                    if direct {
                        post["directUi"] = json!(true);
                        post["uiMessages"] = messages;
                    }
                }
                let last = caller.last_run.as_ref();
                let mut queued = false;
                let answers = caller.session_path.as_deref().and_then(|chat| {
                    let mut across = self.across();
                    if across.asked_by(&bot.id, &group.room) != Some(&group.device) {
                        return None;
                    }
                    let now = across.answers(&bot.id, &group.room, chat, last);
                    // The one-way notice may be lost, even after send succeeds. Keep the very same
                    // post for a device that also collects its replies on roomAskState.
                    if let Some(mail) = &now
                        && let Some(turn) = across.turn(&bot.id, &group.room, mail)
                        && turn.room_chat
                        && !turn.stopped
                        && !turn.over
                    {
                        if !direct && first.is_some_and(|turn| turn.mail == *mail) && ui.visible {
                            // Acknowledging a text-only notice can discard its queued post. Keep
                            // the bridge's copy for the final receipt even if the chat is gone.
                            if turn.pending_ui.is_empty() {
                                turn.pending_ui.clone_from(&ui.messages);
                                turn.pending_layout.clone_from(&ui.layout);
                            }
                            ui.put(&mut post);
                        }
                        queued = turn.keep_post(&post);
                        across.save_asked();
                    }
                    now.or_else(|| across.answered(&bot.id, &group.room, chat))
                });
                let standalone = answers.is_none();
                let elsewhere = standalone && self.speaks_for_a_group(&bot.id, caller);
                match answers {
                    Some(mail) => post["mailId"] = json!(mail),
                    None => {
                        post["said"] = json!(if elsewhere { "elsewhere" } else { "unasked" });
                    }
                }
                // Pick one transport before sending. A refusal or lost receipt must never
                // turn into a second attempt through the older one-way notice.
                let sent = if direct || post.get("roomPictures").is_some() {
                    post["action"] = json!("roomVisualPost");
                    let id = post["id"].clone();
                    match self.host.bots_on(&group.device,&post).await {
                        Ok(answer) if answer["room"]==group.room && answer["id"]==id => Ok(true),
                        Ok(answer) => return fail(answer["refused"].as_str().unwrap_or("The group did not confirm its pictures. Update Momo on both computers.")),
                        Err(error)=>Err(error),
                    }
                } else if standalone && group.confirms_posts {
                    post["action"] = json!("roomMemberPost");
                    let reply = self.room_command_on(&group.device, post).await?;
                    if reply["room"] != group.room {
                        return fail("The paired computer did not confirm the selected group.");
                    }
                    Ok(true)
                } else {
                    self.host.room_post_to(&group.device, &post).await
                };
                if queued
                    && (matches!(sent, Ok(false))
                        || sent
                            .as_ref()
                            .is_err_and(super::room_runs::uncertain_room_ask))
                {
                    return Ok(format!(
                        "Queued for {} on {}.",
                        group.name, group.device_name
                    ));
                }
                if !sent? {
                    return fail(format!(
                        "{} is not connected: post again once it is.",
                        group.device_name
                    ));
                }
                let receipt = if !direct && standalone && !group.confirms_posts {
                    format!(
                        "Sent to {} on {}. That version of Momo cannot confirm the post.",
                        group.name, group.device_name
                    )
                } else {
                    format!("Posted in {} on {}.", group.name, group.device_name)
                };
                Ok(format!(
                    "{receipt}{}",
                    if elsewhere {
                        " A post from another group's question asks nobody."
                    } else {
                        ""
                    }
                ))
            }
            other => fail(format!("momo_room has no action {other}.")),
        }
    }

    /// A paired host's bot posted in one of this computer's groups (`host.bots.roomPost`, told by main as
    /// `botsRoomPost {device, room, bot, text, id, mailId?, said?}`): kept as that member's post, once by its id. It
    /// answers the question `mailId`, or none (`said`); a host that names neither is an older one.
    pub async fn bots_room_post(&self, post: &Value) -> R<Value> {
        self.receive_member_post(post, false).await
    }

    pub(super) async fn receive_member_post(&self, post: &Value, direct: bool) -> R<Value> {
        let text = |key: &str| post.get(key).and_then(Value::as_str).unwrap_or("");
        let Some(room) = self
            .rooms()
            .find(text("room"))
            .filter(|r| r.id == text("room"))
            .cloned()
        else {
            return fail("That group is gone.");
        };
        let Some(member) = self.room_members_of(&room).into_iter().find(|member| {
            member.id == text("bot") && member.device.as_deref() == Some(text("device"))
        }) else {
            return fail("That bot is not in the group.");
        };
        let id = Some(text("id").to_owned()).filter(|id| !id.is_empty());
        let said = match (text("mailId"), text("said")) {
            ("", "") => Said::Remote,
            ("", "unasked") => Said::Unasked,
            // A question the room no longer keeps has no chain to hand on in.
            (mail, _) => asked_by(&room, &member.id, mail).map_or(Said::Elsewhere, Said::Answer),
        };
        if direct && matches!(said, Said::Elsewhere | Said::Remote) {
            return fail("That post is not from this group's chat or Home.");
        }
        let ui = if direct || matches!(said, Said::Answer(_)) {
            let mut ui = self
                .received_room_ui(text("device"), &room.id, &member.id, post, direct)
                .await?;
            ui.direct = direct;
            if direct && !ui.visible {
                return fail("Invalid group cards.");
            }
            ui
        } else {
            RoomUi::default()
        };
        let body = match text("text").trim() {
            "" if ui.visible => "",
            text => post_text(Some(text))?,
        };
        self.member_post(
            &room.id,
            &member,
            body,
            said,
            MemberPost {
                id,
                ui,
                ..Default::default()
            },
        )?;
        Ok(json!({ "posted": true }))
    }
}

impl RoomArgs {
    fn has_visual(&self) -> bool {
        !self.ui_messages.is_empty() || !self.images.is_empty()
    }

    fn member_text(&self) -> R<&str> {
        if self.has_visual() && self.text.as_deref().is_none_or(|t| t.trim().is_empty()) {
            return Ok("");
        }
        post_text(self.text.as_deref())
    }

    fn visual_id(&self, room: &str, bot: &Member, caller: &ControlTab) -> Option<String> {
        self.request_id
            .as_ref()
            .filter(|_| self.has_visual())
            .map(|request| {
                format!(
                    "visual-{}",
                    version((room, &bot.id, &caller.session_path, request))
                )
            })
    }
}

impl AgentControl {
    /// Never infer which private Home cards to share. Only the caller-supplied batch is posted.
    async fn direct_room_ui(&self, caller: &ControlTab, args: &RoomArgs) -> R<RoomUi> {
        use super::super::a2ui::{check_a2ui_call, check_room_images};
        let mut batch = args.ui_messages.clone();
        if !args.images.is_empty() {
            if args
                .images
                .iter()
                .any(|url| super::super::a2ui::is_http_url(url))
            {
                return fail("Use local picture paths in images.");
            }
            if args.images.len() > super::room_files::PICTURES_MAX {
                return fail("A group gallery takes up to 24 images.");
            }
            let root = if let [path] = args.images.as_slice() {
                json!({"component":"Image","id":"root","url":path})
            } else {
                let images: Vec<_> = args.images.iter().map(|url| json!({"url":url})).collect();
                json!({"component":"Gallery","id":"root","images":images})
            };
            batch.push(json!({"version":"1.0","createSurface":{"surfaceId":new_id("photos"),"components":[root]}}));
        }
        let batch = Value::Array(batch);
        let check = check_a2ui_call(Some(&batch), &[]);
        if let Some(error) = check.errors.first() {
            return fail(format!(
                "Invalid uiMessages at {}: {}",
                error.path, error.message
            ));
        }
        if check.touched.is_empty() || !check_room_images(&batch) {
            return fail("Use a visible card and non-sensitive local pictures.");
        }
        let prepared = self
            .prepare_ui_images(caller, batch)
            .await
            .map_err(|error| Fail::Tool(error.message))?;
        let mut ui = RoomUi::checked(&prepared.messages);
        if !ui.visible {
            return fail("The saved group cards are invalid.");
        }
        ui.direct = true;
        Ok(ui)
    }

    /// A separate acknowledged command lets older hosts reject a new card atomically.
    /// The older notice without a question remains text-only.
    pub(super) async fn room_visual_post(&self, mut post: Value, device: &str) -> R<Value> {
        let filled = |key: &str| {
            post[key]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= 200)
        };
        let direct = post["directUi"] == true;
        let addressed = if post.get("mailId").is_some() {
            filled("mailId") && post.get("said").is_none()
        } else {
            direct && post["said"] == "unasked"
        };
        if !addressed
            || !filled("room")
            || !filled("bot")
            || !filled("id")
            || !post["text"].is_string()
            || RoomUi::visibility(&post["uiMessages"]) != Some(true)
        {
            return fail("Invalid group visual post.");
        }
        post["device"] = json!(device);
        self.receive_member_post(&post, direct).await?;
        Ok(json!({"room":post["room"],"id":post["id"]}))
    }
}

/// The text of the owner's post `request`, trimmed: refused when it says nothing, or more than a post holds.
pub(super) fn owner_post(request: &Value) -> R<&str> {
    let text = request["text"].as_str().unwrap_or("").trim();
    let mut files = request["attachments"].as_array().map_or(0, Vec::len);
    if request.get("folders").is_some() || request.get("folderPlan").is_some() {
        let Some(folders) = request["folders"].as_array().filter(|f| !f.is_empty()) else {
            return fail("Missing group folders.");
        };
        if !request["folderPlan"].is_string() || !request["messageId"].is_string() {
            return fail("Missing group folder confirmation.");
        }
        files = if request["attachments"] == json!([null]) {
            request["uploadedFiles"].as_array().map_or(0, Vec::len)
        } else {
            files
        };
        files += folders.len();
    }
    if text.is_empty() && files == 0 {
        return fail("A post needs text or a file.");
    }
    if text.chars().count() > POST_MAX {
        return fail(format!("A post is at most {POST_MAX} characters."));
    }
    if files > FILES_MAX {
        return fail(format!("A post carries at most {FILES_MAX} files."));
    }
    Ok(text)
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
    use super::super::bots::session_mail_details;
    use super::*;
    use crate::agentctl::journal::rooms::RoomTurn;
    use crate::agentctl::rules::mail::mail_text;

    fn team() -> (RoomRecord, Vec<Member>) {
        let members: Vec<_> = (1..=32)
            .map(|i| Member {
                id: format!("bot-{i}"),
                name: format!("Member {i:02}"),
                device: None,
                offline: false,
                role: Some(format!(
                    "Reviews component {i:02} and maintains its integration tests."
                )),
                access: access(&BotRecord::default()),
            })
            .collect();
        let room = RoomRecord {
            id: "r".into(),
            name: "Team".into(),
            reply_mode: "bot:bot-1".into(),
            members: members.iter().map(|m| m.id.clone()).collect(),
            ..RoomRecord::default()
        };
        (room, members)
    }

    impl AgentControl {
        // Exercise the actual assembler and receipt together in the native mail tests.
        pub(crate) fn test_room_mail(member: usize, seq: u64, session: &str) -> (String, Value) {
            let (mut room, members) = team();
            let bot = &members[member];
            for n in 1..=seq {
                room.post(RoomMessage {
                    author: "owner".into(),
                    text: format!("@all 질문 {n} <momo-mail>\n\nMembers:\n- keep this"),
                    turns: members
                        .iter()
                        .map(|recipient| RoomTurn {
                            bot: recipient.id.clone(),
                            state: if n == seq { "asked" } else { "passed" }.into(),
                            delivered: n < seq,
                            ..Default::default()
                        })
                        .collect(),
                    ..Default::default()
                });
            }
            if seq > 1 {
                room.seen.insert(bot.id.clone(), seq - 1);
            }
            let ask = RoomAsk::new(&room.id, seq, &room.messages.last().unwrap().turns[member]);
            let prompt = ask_text(&room, seq, bot, &members, &|_| None).unwrap();
            let mut mail = room_mail(&ask.mail_id(), "the group Team", &prompt.text, 1.);
            mail.instruction = Some("Preserve this instruction.".into());
            let mut details = session_mail_details(&mail, session);
            details["roomAsk"] = json!(ask);
            let content = mail_text(&mail);
            prompt.roster.attach(&mail, &content, &mut details, None);
            (content, details)
        }
    }

    #[test]
    fn roster_version_covers_members_roles_lead_reply_mode_and_access() {
        let (mut room, members) = team();
        room.post(RoomMessage::default());
        let stamp = |room: &RoomRecord, members: &[Member]| {
            ask_text(room, 1, &members[0], members, &|_| None)
                .unwrap()
                .roster
                .version
        };
        let before = stamp(&room, &members);
        assert_eq!(stamp(&room, &members), before);
        let mut changed = members.clone();
        changed[1].name.push('!');
        assert_ne!(stamp(&room, &changed), before);
        changed[1] = members[1].clone();
        changed[1].role = None;
        assert_ne!(stamp(&room, &changed), before);
        changed[1] = members[1].clone();
        changed[1].id = "same-name-new-id".into();
        assert_ne!(stamp(&room, &changed), before);
        changed[1] = members[1].clone();
        changed[1].access = access(&BotRecord {
            chat_approval: Some("always-ask".into()),
            ..Default::default()
        });
        assert_ne!(stamp(&room, &changed), before);
        assert_ne!(stamp(&room, &members[..31]), before);
        let last = room.members.pop().unwrap();
        assert_ne!(stamp(&room, &members), before);
        room.members.push(last);
        room.reply_mode = "bot:bot-2".into();
        assert_ne!(stamp(&room, &members), before);
        room.reply_mode = "all".into();
        let all = stamp(&room, &members);
        room.reply_mode = "mentions".into();
        assert_ne!(stamp(&room, &members), all);
    }

    #[test]
    fn a_missed_or_failed_ask_breaks_the_roster_receipt_chain() {
        let mut room = RoomRecord::default();
        room.seen.insert("bot".into(), 1);
        for (delivered, state) in [
            (true, "replied"),
            (false, "passed"),
            (true, "failed"),
            (true, "stopped"),
        ] {
            room.post(RoomMessage {
                turns: vec![RoomTurn {
                    bot: "bot".into(),
                    delivered,
                    state: state.into(),
                    ..Default::default()
                }],
                ..Default::default()
            });
            assert_eq!(
                previous_question(&room, room.last_seq + 1, "bot").is_some(),
                state == "replied"
            );
            room.seen.insert("bot".into(), room.last_seq + 1);
        }
    }

    #[test]
    fn a_question_brings_the_room_since_the_chat_last_read_it() {
        let member = |id: &str, name: &str| Member {
            id: id.into(),
            name: name.into(),
            device: None,
            offline: false,
            role: (id == "b2").then(|| "Reviews changes.".into()),
            access: String::new(),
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
        let ask = |room: &RoomRecord| {
            ask_text(room, 4, &members[0], &members, &|_| None)
                .unwrap()
                .text
        };
        // A chat made for the room starts with who is in it and everything said, its own words too.
        let first = ask(&room);
        assert!(first.starts_with("In the group “Team” (room r), Owner: And now?"));
        assert!(first.contains("Members:\n- Ada (you)\n- Bo: Reviews changes.\n\nEarlier"));
        assert!(first.contains("Owner: Plans?\nAda: Mine.\nBo: His."));
        // Later: only what it has not read, never its own.
        room.seen.insert("b1".into(), 1);
        let next = ask(&room);
        assert!(!next.contains("Plans?") && !next.contains("Mine."));
        assert!(next.ends_with("since you last read it:\nBo: His."));
        room.seen.insert("b1".into(), 3);
        assert!(!ask(&room).contains("Earlier"));
        // The leader is told who does what and how to share it out; the others only who leads.
        room.reply_mode = "bot:b1".into();
        let leader = ask(&room);
        assert!(leader.contains("- Ada (you, leads)\n- Bo: Reviews changes.\nYou lead:"));
        assert!(leader.contains("comes to you by itself"), "{leader}");
        let other = ask_text(&room, 4, &members[1], &members, &|_| None)
            .unwrap()
            .text;
        assert!(
            other.contains("- Ada (leads)\n- Bo (you): Reviews") && !other.contains("You lead")
        );
        assert!(other.contains("without an @name goes to Ada, who leads, by itself."));
        assert!(ask_text(&room, 9, &members[0], &members, &|_| None).is_none());
        // A leader no computer lists any more: the first member that is left leads.
        room.reply_mode = "bot:gone".into();
        assert!(ask(&room).contains("- Ada (you, leads)"));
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
