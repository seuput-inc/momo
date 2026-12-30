//! Groups across paired computers (control-tools.md › Bots, items and rooms › Groups and rooms).
//!
//! - A group lives on one computer, its owner. Its feed for paired devices carries its groups as this computer keeps
//!   them, each with a `roster`: who is in it by the owner's own view (`device` absent: the owner's bot, `yours`: the
//!   asking device's). [`from_host`] turns that into the reader's view: the group's `device` is its owner, and a member
//!   without a `device` is the reader's own bot. A computer of an older Momo sends no groups and is sent none.
//! - A change to such a group (`room… {device, id, …}`) goes to its owner, which checks and makes it as its own and
//!   answers with the group's id. Nothing of it is written here: the owner's next feed brings it.
//! - A new group whose bots are all on one connected computer that shares its groups is made there ([`room_home`]).
//! - A bot is in one group at most on whichever computers: this one's groups and the last copy of every host's count.
//! - A device's post asks only members that take messages from that device, whoever's computer the group is on.
//!
//! [`room_home`]: AgentControl::room_home

use std::collections::{BinaryHeap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::MutexGuard;

use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::room_model::{NOT_SET, ROOM_MODEL};
use super::room_ui::RoomUi;
use super::rooms::{GONE, Member, owner_post, refuse};
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::rooms::{Post, RoomRecord, Rooms};

/// The owner's changes to a group (`BotsRequest`), on this computer or on the one that owns it.
const ACTIONS: [&str; 8] = [
    "roomCreate",
    "roomUpdate",
    "roomDelete",
    "roomPost",
    "roomRetry",
    "roomStop",
    "roomSeen",
    ROOM_MODEL,
];
/// What a feed for a paired device carries of the groups at most: the oldest posts of the fullest group go first, so
/// the frame always fits the link (`codec::MAX_FRAME_BYTES`) beside the bots and items.
const SHARED_MAX: usize = 4 * 1024 * 1024;
/// A group's id or a device's, at most.
const ID_MAX: usize = 200;

pub(super) fn is_room_action(action: &str) -> bool {
    matches!(
        action,
        "roomAttachmentCheck" | "roomAttachmentStep" | "roomAttachmentPost" | "roomFolderPlan"
    ) || ACTIONS.contains(&action)
}

/// Trim references before copying the public posts. On equal byte counts the last
/// group loses its oldest post first, as in the original max_by_key traversal.
fn fit_for_link(rooms: &mut [VecDeque<&Post>], max: usize) {
    let mut sizes: BinaryHeap<(usize, usize)> = rooms
        .iter()
        .enumerate()
        .map(|(i, posts)| (posts.iter().map(|post| post.public_bytes()).sum(), i))
        .collect();
    let mut total: usize = sizes.iter().map(|(size, _)| size).sum();
    while total > max {
        let (size, i) = sizes.pop().expect("nonempty groups");
        let gone = rooms[i].pop_front().expect("nonempty group").public_bytes();
        total -= gone;
        sizes.push((size - gone, i));
    }
}

/// Marks in a feed for the paired device `peer` which members are its own bots: it need not know its own id.
pub(super) fn mark_yours(feed: &mut Value, peer: &str) {
    let rooms = feed.get_mut("rooms").and_then(Value::as_array_mut);
    for room in rooms.into_iter().flatten() {
        // Older owners check membership too, but only accept the one-way post notice.
        room["memberPostReceipt"] = Value::Bool(true);
        for member in room["roster"].as_array_mut().into_iter().flatten() {
            if member["device"] == peer
                && let Some(member) = member.as_object_mut()
            {
                member.remove("device");
                member.insert("yours".into(), Value::Bool(true));
            }
        }
    }
}

fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= ID_MAX && !id.contains(char::is_control)
}

/// The groups of the host `device`'s feed as this computer shows them; one of another shape is left out. None: the host
/// shares none (an older Momo).
pub(super) fn from_host(rooms: Option<&Value>, device: &str) -> Option<Vec<Value>> {
    let rooms = rooms?.as_array()?;
    let of_host = |room: &Value| {
        // A malformed or oversized card must not hide the text or invalidate the whole room.
        // In-progress tool calls belong exclusively to the host's recovery journal.
        let mut copy = room.clone();
        for post in copy
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            // Only the owning journal can supply member delivery paths.
            if let Some(fields) = post.as_object_mut() {
                fields.remove("memberFiles");
            }
            if let Some(ui) = post.get("uiMessages")
                && (post["author"] == "owner" || RoomUi::visibility(ui).is_none())
                && let Some(fields) = post.as_object_mut()
            {
                fields.remove("uiMessages");
            }
            if post.get("uiOffsets").is_some()
                && momo_remote::remote::devices::notices::room_ui_offsets(post).is_none()
                && let Some(fields) = post.as_object_mut()
            {
                fields.remove("uiOffsets");
            }
            for turn in post
                .get_mut("turns")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                if let Some(fields) = turn.as_object_mut() {
                    fields.remove("pendingUi");
                    fields.remove("pendingLayout");
                }
            }
        }
        let mut record: RoomRecord = serde_json::from_value(copy).ok()?;
        record.messages.retain(|post| RoomUi::show_post(post));
        if !plain_id(&record.id) || record.name.is_empty() {
            return None;
        }
        let roster: Vec<Value> = room["roster"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|member| {
                let id = member["id"].as_str().filter(|id| plain_id(id))?;
                let mut shown = json!({ "id": id, "name": member["name"].as_str()? });
                if member["yours"] != true {
                    let on = member["device"].as_str().unwrap_or(device);
                    shown["device"] = json!(on);
                }
                Some(shown)
            })
            .collect();
        let mut shown = serde_json::to_value(record).ok()?;
        if room["memberPostReceipt"] == true {
            shown["memberPostReceipt"] = Value::Bool(true);
        }
        shown["device"] = json!(device);
        shown["roster"] = Value::Array(roster);
        Some(shown)
    };
    Some(rooms.iter().filter_map(of_host).collect())
}

/// Puts the groups of a feed this computer read of the host `device` in its own view.
pub(super) fn localize(feed: &mut Value, device: &str) {
    if feed.get("rooms").is_none() {
        return;
    }
    match from_host(feed.get("rooms"), device) {
        Some(rooms) => feed["rooms"] = Value::Array(rooms),
        None => {
            feed.as_object_mut().map(|fields| fields.remove("rooms"));
        }
    }
}

pub(super) fn members_of(room: &Value) -> impl Iterator<Item = &str> {
    let members = room["members"].as_array().into_iter().flatten();
    members.filter_map(Value::as_str)
}

/// Whether the bot takes messages from the paired device `device`, by its own record or a host's row of it.
fn reaches(
    all_paired: bool,
    reach: impl IntoIterator<Item = impl AsRef<str>>,
    device: &str,
) -> bool {
    all_paired || reach.into_iter().any(|known| known.as_ref() == device)
}

pub(super) fn takes_from(bot: &BotRecord, device: &str) -> bool {
    reaches(bot.all_paired == Some(true), &bot.reach, device)
}

/// A snapshot so the pool can walk openers without holding a journal lock.
#[derive(Default)]
pub struct GroupChats {
    pub bots: HashSet<String>,
    pub local: HashSet<String>,
    pub workers: HashSet<(String, String)>,
    pub folders: Vec<String>,
}

impl AgentControl {
    pub fn group_chats(&self) -> GroupChats {
        let mut group = GroupChats::default();
        for room in self.rooms().all() {
            group.bots.extend(room.members.iter().cloned());
        }
        for (_, _, room) in self.across().copies.rooms() {
            group.bots.extend(members_of(room).map(str::to_owned));
        }
        if group.bots.is_empty() {
            return group;
        }
        for bot in self
            .bots()
            .all()
            .iter()
            .filter(|bot| group.bots.contains(&bot.id))
        {
            group.folders.push(bot.folder.clone());
            group.local.extend(
                bot.home
                    .iter()
                    .chain(&bot.sessions)
                    .chain(&bot.room_chats)
                    .cloned(),
            );
            for w in &bot.workers {
                if let Some(device) = &w.device {
                    group.workers.insert((device.clone(), w.session.clone()));
                } else {
                    group.local.insert(w.session.clone());
                }
            }
        }
        group
    }

    #[cfg(test)]
    pub(super) fn rooms_view(&self) -> Value {
        self.rooms_view_for(false)
    }

    /// Always answer with a complete snapshot. Only the paired view has a link budget.
    /// A provider can rename a chat or its owner can make it the home between two reads.
    pub(super) fn rooms_view_for(&self, peer: bool) -> Value {
        let rooms = self.rooms().snapshots();
        let mut messages: Vec<VecDeque<_>> = rooms
            .iter()
            .map(|room| {
                room.messages
                    .posts()
                    .iter()
                    .filter(|post| post.visible(RoomUi::show_post))
                    .collect()
            })
            .collect();
        if peer {
            fit_for_link(&mut messages, SHARED_MAX);
        }
        let mut view = Vec::with_capacity(rooms.len());
        for (snapshot, posts) in rooms.iter().zip(messages) {
            let room = &snapshot.header;
            let mut fields = snapshot.fields.clone();
            fields["threads"] = Value::Object(
                room.threads
                    .keys()
                    .filter_map(|bot| {
                        Some((bot.clone(), Value::String(self.room_chat(room, bot)?)))
                    })
                    .collect(),
            );
            fields["messages"] = Value::Array(
                posts
                    .into_iter()
                    .map(|post| post.public().clone())
                    .collect(),
            );
            fields["roster"] = Value::Array(self.roster(room));
            // A page of an older Momo refuses a group without the limits it could set.
            fields["maxHandoffDepth"] = json!(5);
            fields["maxHandoffsPerTurn"] = json!(8);
            view.push(fields);
        }
        Value::Array(view)
    }

    /// Who is in `room` now, in member order; a member no computer lists any more is left out.
    pub(super) fn roster(&self, room: &RoomRecord) -> Vec<Value> {
        let member = |id: &String| {
            let own = self
                .bots()
                .find(id)
                .map(|bot| (bot.id.clone(), bot.name.clone()));
            if let Some((id, name)) = own {
                return Some(json!({ "id": id, "name": name }));
            }
            let (device, name) = self.across().copies.named(id)?;
            Some(json!({ "id": id, "name": name, "device": device }))
        };
        room.members.iter().filter_map(member).collect()
    }

    /// Changes whenever a group's roster does: a member renamed, deleted or back, here or on its own computer.
    pub(super) fn rosters_stamp(&self) -> u64 {
        let rooms: Vec<(String, Vec<String>)> = {
            let rooms = self.rooms();
            let all = rooms.all().iter();
            all.map(|room| (room.id.clone(), room.members.clone()))
                .collect()
        };
        let mut hash = std::hash::DefaultHasher::new();
        for (id, members) in rooms {
            id.hash(&mut hash);
            for member in members {
                let own = self
                    .bots()
                    .find(&member)
                    .map(|bot| (String::new(), bot.name.clone()));
                own.or_else(|| self.across().copies.named(&member))
                    .hash(&mut hash);
            }
        }
        hash.finish()
    }

    /// The computer a new group of `keys` is made on, with its bots by id: the host every one of them is on, when it is
    /// connected and shares its groups. None: this one.
    fn room_home(&self, keys: &[Value]) -> Option<(String, Vec<Value>)> {
        let mut home: Option<String> = None;
        let mut ids = Vec::new();
        for key in keys {
            let key = key.as_str()?;
            if self.bots().find(key).is_some() {
                return None;
            }
            let (device, bot) = self.across().copies.bot(key)?;
            if home.get_or_insert_with(|| device.clone()) != &device {
                return None;
            }
            ids.push(bot["id"].clone());
        }
        let home = home?;
        let ready = {
            let across = self.across();
            let host = across.copies.host(&home)?;
            host.online && host.rooms.is_some()
        };
        ready.then_some((home, ids))
    }

    /// Refuses `members` for the group `id` (empty: a new one) of the computer `at` (None: this one) when another
    /// group, on any computer, holds one that is new to it. Those it has already are let be, also when an older Momo
    /// put one in two groups.
    pub(super) fn free_for(&self, at: Option<&str>, id: &str, members: &[String]) -> R<()> {
        self.rooms_for(at, id, members).map(drop)
    }

    /// Hold the local journal from the last membership check through the write. Two concurrent
    /// invitations to different groups cannot both take the same bot. Never nest the copies lock.
    pub(super) fn rooms_for(
        &self,
        at: Option<&str>,
        id: &str,
        members: &[String],
    ) -> R<MutexGuard<'_, Rooms>> {
        if at.is_none() {
            self.room_writable(id)?;
        }
        let away: Vec<_> = {
            let across = self.across();
            let kept = at.and_then(|device| across.copies.room(device, id));
            members
                .iter()
                .filter(|bot| {
                    !kept.is_some_and(|room| members_of(room).any(|member| member == *bot))
                })
                .map(|bot| {
                    let held = across.copies.rooms().find_map(|(device, host, room)| {
                        let other = at != Some(device) || room["id"] != id;
                        (other && members_of(room).any(|member| member == bot)).then(|| {
                            format!("\"{}\" on {host}", room["name"].as_str().unwrap_or(""))
                        })
                    });
                    (bot, held)
                })
                .collect()
        };
        let rooms = self.rooms();
        let own = rooms
            .all()
            .iter()
            .find(|room| at.is_none() && room.id == id);
        for (bot, remote) in away {
            if own.is_some_and(|room| room.members.contains(bot)) {
                continue;
            }
            let here = rooms
                .all()
                .iter()
                .find(|room| (at.is_some() || room.id != id) && room.members.contains(bot));
            let held = here.map(|room| format!("\"{}\"", room.name)).or(remote);
            if let Some(group) = held {
                drop(rooms);
                let own = self.bots().find(bot).map(|bot| bot.name.clone());
                let name = own.or_else(|| Some(self.across().copies.named(bot)?.1));
                return refuse(
                    "room_bot_grouped",
                    format!(
                        "{} is already in the group {group}. A bot is in one group at a time.",
                        name.as_deref().unwrap_or(bot)
                    ),
                );
            }
        }
        Ok(rooms)
    }

    /// The owner's change to a group, on the computer that owns it (`device`; absent or null: this one, and for a new
    /// group wherever it belongs).
    pub(super) async fn room_command(&self, mut request: Value) -> R<Value> {
        let device = request.as_object_mut().and_then(|map| map.remove("device"));
        let device = match device {
            Some(Value::String(device)) if !device.is_empty() => Some(device),
            None | Some(Value::Null) if request["action"] == "roomCreate" => {
                let keys = request["bots"].as_array().cloned().unwrap_or_default();
                self.room_home(&keys).map(|(device, ids)| {
                    request["bots"] = Value::Array(ids);
                    device
                })
            }
            None | Some(Value::Null) => None,
            _ => return fail("Select a paired computer by its id."),
        };
        if request["action"] == "roomFolderPlan" {
            return match device {
                Some(device) => self.room_command_on(&device, request).await,
                None => self.owner_folder_plan(&request, None),
            };
        }
        let mut not_set = Value::Null;
        let made = match &device {
            Some(device) => {
                let mut answer = self.room_command_on(device, request.clone()).await?;
                not_set = answer[NOT_SET].take();
                answer["room"].as_str().map(str::to_owned)
            }
            None if request["action"] == ROOM_MODEL => {
                not_set = self.set_room_model(&request).await?;
                None
            }
            None => self.owner_room(&request, None).await?,
        };
        // Acknowledge only the request. The owning host's feed carries the actual
        // watermark (clamped to the last post and never moving backwards).
        if request["action"] == "roomSeen" && request["roomSeenDelta"] == true {
            return Ok(json!({ "roomSeen": { "id": request["id"], "seq": request["seq"] } }));
        }
        let mut state = self.bots_state();
        if request["action"] == ROOM_MODEL {
            state[NOT_SET] = not_set;
        }
        if request["action"] == "roomCreate"
            && let Some(id) = made
        {
            state["madeRoom"] = json!({ "id": id });
            if let Some(device) = device {
                state["madeRoom"]["device"] = json!(device);
            }
        }
        Ok(state)
    }

    /// The change `request` to a group of the host `device`, made there: its answer, which names the group.
    pub(super) async fn room_command_on(&self, device: &str, mut request: Value) -> R<Value> {
        let host = {
            let across = self.across();
            let copy = across.copies.host(device);
            copy.map(|copy| (copy.name.clone(), copy.online, copy.rooms.is_some()))
        };
        let Some((name, online, shares)) = host else {
            return fail("Select a paired computer by its id.");
        };
        if !online {
            return refuse(
                "room_host_offline",
                format!("{name} is offline: its groups change only while it is connected."),
            );
        }
        let old = || format!("{name} needs a newer Momo to share its groups.");
        if !shares {
            return refuse("room_host_old", old());
        }
        if let Some(bots) = request["bots"].as_array() {
            let id = request["id"].as_str().unwrap_or("");
            let members: Vec<String> = bots
                .iter()
                .filter_map(|bot| Some(bot.as_str()?.to_owned()))
                .collect();
            self.free_for(Some(device), id, &members)?;
        }
        let folders = request["action"] == "roomPost"
            && (request.get("folders").is_some() || request.get("folderPlan").is_some());
        if folders {
            owner_post(&request)?;
            super::rooms::owner_folders::check_remote_references(&request)?;
            // An old roomPost implementation must refuse before moving uploads or posting text.
            request["uploadedFiles"] = request["attachments"].take();
            request["attachments"] = json!([null]);
        }
        // Whose files a post names is the owner's link to say.
        request.as_object_mut().map(|map| map.remove("uploader"));
        let answer = match self.host.bots_on(device, &request).await {
            Err(error) if error.message().contains("cannot room") => {
                return refuse("room_host_old", old());
            }
            answer => answer?,
        };
        if folders
            && (answer["room"] != request["id"]
                || answer["folderPlan"] != request["folderPlan"]
                || answer["messageId"] != request["messageId"])
        {
            return fail(
                "The group did not confirm the attachment post. Check the same message id.",
            );
        }
        match answer["room"].as_str() {
            Some(_) => Ok(answer),
            None => Err(Fail::other(answer["refused"].as_str().map_or_else(
                || format!("{name} did not confirm the change to its group."),
                str::to_owned,
            ))),
        }
    }

    /// The paired device `device` changes a group of this computer, as its owner does here.
    pub(super) async fn room_from(
        &self,
        mut request: Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        if device.is_empty() {
            return fail("The computer did not say which device this is.");
        }
        match request["action"].as_str() {
            Some("roomFolderPlan") => {
                return self.owner_folder_plan(&request, Some((device, device_name)));
            }
            Some("roomPost")
                if request.get("folders").is_some() || request.get("folderPlan").is_some() =>
            {
                if request["attachments"] != json!([null]) {
                    return fail("Update Momo to post folders in this group.");
                }
                request["attachments"] = request["uploadedFiles"].take();
            }
            Some("roomAttachmentCheck") => {
                return match self.room_attachment_check(&request, device, device_name) {
                    Err(error) if error.has_code(super::room_files::WAIT_FOR_ROSTER) => {
                        Ok(json!({"room":request["room"],"waitingForRoster":true}))
                    }
                    result => result,
                };
            }
            Some("roomAttachmentStep") => {
                return self
                    .room_attachment_step(request, device, device_name)
                    .await;
            }
            Some("roomAttachmentPost") => {
                return self
                    .receive_folder_post(&request, device, device_name)
                    .await;
            }
            _ => {}
        }
        let Some(fields) = request.as_object_mut() else {
            return fail("Not a change to a group.");
        };
        fields.remove("device");
        // Only its own uploads, whatever it says.
        fields.insert("uploader".into(), json!(device));
        let id = request["id"].as_str().unwrap_or("").to_owned();
        if request["action"] == ROOM_MODEL {
            let not_set = self.set_room_model(&request).await?;
            return Ok(json!({ "room": id, NOT_SET: not_set }));
        }
        let made = self
            .owner_room(&request, Some((device, device_name)))
            .await?;
        if request["action"] == "roomPost" && request.get("folders").is_some() {
            return Ok(
                json!({"room":id,"messageId":request["messageId"],"folderPlan":request["folderPlan"]}),
            );
        }
        Ok(json!({ "room": made.unwrap_or(id) }))
    }

    /// How many bots of this computer the post `request` of the paired device `device` asks, each a request on this
    /// computer's models; none for a post the room has already. Refused as the post itself would be.
    pub fn room_asks_here(&self, request: &Value, device: &str, device_name: &str) -> R<u64> {
        let id = request["id"].as_str().unwrap_or("");
        let Some(room) = self.rooms().find(id).cloned() else {
            return refuse(GONE, "That group is gone.");
        };
        if request["action"] == "roomRetry" {
            let Some(member) = self.retry_member(&room, request)? else {
                return Ok(0);
            };
            self.takes_all(std::slice::from_ref(&member), device, device_name)?;
            return Ok(u64::from(member.device.is_none()));
        }
        let text = owner_post(request)?;
        if request["messageId"]
            .as_str()
            .map(str::trim)
            .is_some_and(|id| !id.is_empty() && room.has_post(id))
        {
            return Ok(0);
        }
        let asked = self.asked_members(&room, text);
        self.takes_all(&asked, device, device_name)?;
        Ok(asked
            .iter()
            .filter(|member| member.device.is_none())
            .count() as u64)
    }

    /// Refuses the post of the paired device `device` when one of `asked` takes no messages from it. A member on a
    /// third computer is known by that computer's row, so the group's owner never passes on what it would refuse.
    pub(super) fn takes_all(&self, asked: &[Member], device: &str, device_name: &str) -> R<()> {
        for member in asked {
            let takes = match member.device.as_deref() {
                None => self
                    .bots()
                    .find(&member.id)
                    .is_some_and(|bot| takes_from(bot, device)),
                Some(own) if own == device => true,
                Some(_) => self
                    .across()
                    .copies
                    .bot(&member.id)
                    .is_some_and(|(_, row)| {
                        let reach = row["reach"].as_array().into_iter().flatten();
                        let reach = reach.filter_map(Value::as_str);
                        reaches(row["allPaired"] == true, reach, device)
                    }),
            };
            if !takes {
                return refuse(
                    "room_bot_reach",
                    format!("{} does not take messages from {device_name}.", member.name),
                );
            }
        }
        Ok(())
    }
}
