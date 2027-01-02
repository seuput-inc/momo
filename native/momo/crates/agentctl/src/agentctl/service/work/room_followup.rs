//! An event is a new question in the original chain. Only the bot's own computer
//! keeps the input. The owner serializes the turn and keeps the publication receipt
//! with all its other questions. No worker transcript or Home outcome is a reply.
use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::room_runs::turn_of;
use crate::agentctl::journal::rooms::{GroupOrigin, RoomMessage, RoomRecord, recent_request};
use crate::aimemory::value::iso;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pending {
    followup_id: String,
    origin: GroupOrigin,
    prompt: String,
    pub at: f64,
    mail: Option<String>,
    #[serde(default)]
    accepted: bool,
    #[serde(skip)]
    attempted: Option<f64>,
}

fn key(origin: &GroupOrigin, event: &str) -> String {
    momo_base::sha256_hex(
        json!([
            origin.room,
            origin.created_at,
            origin.bot,
            origin.seq,
            event
        ])
        .to_string()
        .as_bytes(),
    )
}

fn matches_room(room: &RoomRecord, origin: &GroupOrigin) -> bool {
    room.id == origin.room
        && room.created_at == origin.created_at
        && room.members.contains(&origin.bot)
        && origin.seq > 0
        && origin.seq <= room.last_seq
}

impl AgentControl {
    /// A tab's folder or bot alone never proves it was answering a group.
    pub(crate) fn group_origin(&self, chat: &str, bot: &str) -> Option<GroupOrigin> {
        let local = self.bot_by_id(bot).ok()?;
        if local.is_home(chat) {
            return None;
        }
        let chat = local.room_chat(chat)?;
        let room = self
            .rooms()
            .all()
            .iter()
            .find(|room| {
                room.members.iter().any(|id| id == bot)
                    && room
                        .threads
                        .get(bot)
                        .and_then(|path| local.room_chat(path))
                        .as_ref()
                        == Some(&chat)
            })
            .cloned();
        if let Some(room) = room
            && let Some(seq) = self.active_question(&room, bot)
        {
            return Some(GroupOrigin {
                host: None,
                room: room.id,
                bot: bot.to_owned(),
                seq,
                created_at: room.created_at,
            });
        }
        let across = self.across();
        across
            .asked
            .iter()
            .filter(|room| room.bot == bot)
            .flat_map(|room| room.turns.iter().rev())
            .find(|turn| {
                turn.room_chat
                    && turn.sent
                    && !turn.stopped
                    && !turn.over
                    && local.room_chat(&turn.chat).as_ref() == Some(&chat)
            })?
            .origin
            .clone()
    }

    /// Resolve a move only from the owner's durable transfer, never from a room
    /// with the same name or id advertised by another paired device.
    fn group_destination(&self, origin: &GroupOrigin) -> Option<GroupOrigin> {
        if origin.seq == 0 || self.bot_by_id(&origin.bot).is_err() {
            return None;
        }
        let mut destination = origin.clone();
        let here = self
            .rooms()
            .find(&origin.room)
            .is_some_and(|room| matches_room(room, origin));
        match origin.host.as_deref() {
            None if !here => destination.host = Some(self.rooms().forwarded_to(origin)?.to_owned()),
            Some(device) if here && self.room_moved_from(&origin.room, device) => {
                destination.host = None
            }
            _ => {}
        }
        Some(destination)
    }

    pub(crate) fn group_valid(&self, origin: &GroupOrigin) -> bool {
        self.group_destination(origin).is_some()
    }

    pub(crate) fn group_chat(&self, origin: &GroupOrigin) -> Option<String> {
        let destination = self.group_destination(origin)?;
        let bot = self.bot_by_id(&destination.bot).ok()?;
        let path = match destination.host.as_deref() {
            None => self
                .rooms()
                .find(&destination.room)?
                .threads
                .get(&destination.bot)?
                .clone(),
            Some(device) => {
                let across = self.across();
                across
                    .asked
                    .iter()
                    .find(|r| {
                        r.bot == destination.bot && r.device == device && r.room == destination.room
                    })
                    .and_then(|r| r.turns.iter().rev().find(|turn| turn.room_chat))
                    .map(|turn| turn.chat.clone())
                    .or_else(|| {
                        across.copies.room(device, &destination.room)?["threads"][&destination.bot]
                            .as_str()
                            .map(str::to_owned)
                    })?
            }
        };
        bot.room_chat(&path)
    }

    /// A lost response can repeat this command. Only the first insertion starts
    /// a turn, and neither a retry nor the paired host can change its input.
    pub(crate) async fn group_followup(
        &self,
        origin: &GroupOrigin,
        event: &str,
        prompt: &str,
    ) -> R<bool> {
        let Some(destination) = self.group_destination(origin) else {
            return Ok(false);
        };
        let id = key(origin, event);
        let now = self.now();
        {
            let mut across = self.across();
            across
                .followups
                .retain(|input| recent_request(input.at, now));
            if !across
                .followups
                .iter()
                .any(|input| input.followup_id == id && input.origin == destination)
            {
                across.followups.push(Pending {
                    followup_id: id.clone(),
                    origin: destination.clone(),
                    prompt: prompt.into(),
                    at: now,
                    mail: None,
                    accepted: false,
                    attempted: Some(now),
                });
                across.save_asked();
            }
        }
        self.start_followup(&destination, &id).await
    }

    async fn start_followup(&self, destination: &GroupOrigin, id: &str) -> R<bool> {
        let response = self.followup_command(destination, id, "start").await?;
        let accepted = response["accepted"]
            .as_bool()
            .ok_or_else(|| Fail::other("Missing group follow-up receipt."))?;
        let mut across = self.across();
        if accepted {
            if let Some(input) = across
                .followups
                .iter_mut()
                .find(|p| p.followup_id == id && &p.origin == destination)
            {
                input.accepted = true;
            }
        } else {
            across
                .followups
                .retain(|p| p.followup_id != id || &p.origin != destination);
        }
        across.save_asked();
        Ok(accepted)
    }

    /// A link can fail on either side of the owner's acceptance. Use the same
    /// receipt after reconnect or relaunch. The normal room queue owns retries
    /// once it has acknowledged the command.
    pub(super) async fn retry_followups(&self) {
        let now = self.now();
        let retry = {
            let mut across = self.across();
            across.followups.retain(|p| recent_request(p.at, now));
            across
                .followups
                .iter_mut()
                .filter(|p| {
                    !p.accepted
                        && p.mail.is_none()
                        && p.attempted.is_none_or(|last| now - last >= 30_000.0)
                })
                .map(|p| {
                    p.attempted = Some(now);
                    (p.origin.clone(), p.followup_id.clone())
                })
                .collect::<Vec<_>>()
        };
        for (origin, id) in retry {
            if !self.group_paused(&origin) && self.group_valid(&origin) {
                let _ = self.start_followup(&origin, &id).await;
            }
        }
    }

    /// Only the completed recovery question proves a worker was given another
    /// chance. A later question or an unrelated Home turn proves nothing.
    pub(crate) fn group_completed(&self, origin: &GroupOrigin, event: &str) -> bool {
        let id = key(origin, event);
        if self.rooms().find(&origin.room).is_some_and(|room| {
            matches_room(room, origin)
                && room
                    .messages
                    .iter()
                    .flat_map(|post| &post.turns)
                    .any(|turn| {
                        turn.bot == origin.bot
                            && turn.followup.as_deref() == Some(&id)
                            && matches!(turn.state.as_str(), "passed" | "replied")
                    })
        }) {
            return true;
        }
        let mut across = self.across();
        let mail = across
            .followups
            .iter()
            .find(|input| input.followup_id == id)
            .and_then(|input| input.mail.clone());
        let Some(mail) = mail else { return false };
        across
            .turn(&origin.bot, &origin.room, &mail)
            .is_some_and(|turn| {
                turn.followup
                    && turn.over
                    && !turn.stopped
                    && turn
                        .result
                        .as_ref()
                        .is_some_and(|result| result["state"] == "passed")
            })
    }

    pub(crate) async fn group_followup_pending(
        &self,
        origin: &GroupOrigin,
        event: &str,
    ) -> R<Option<bool>> {
        let Some(destination) = self.group_destination(origin) else {
            return fail("That group is gone.");
        };
        let result = self
            .followup_command(&destination, &key(origin, event), "state")
            .await?;
        match result["state"].as_str() {
            Some("asked") => Ok(Some(result["delivered"] == true)),
            Some("passed" | "replied") => Ok(None),
            _ => fail("The group follow-up did not finish."),
        }
    }

    pub(crate) async fn stop_group_followup(&self, origin: &GroupOrigin, event: &str) -> R<()> {
        if let Some(destination) = self.group_destination(origin) {
            self.followup_command(&destination, &key(origin, event), "stop")
                .await?;
        }
        Ok(())
    }

    async fn followup_command(&self, origin: &GroupOrigin, id: &str, op: &str) -> R<Value> {
        if let Some(host) = &origin.host {
            let request = json!({"action":"roomFollowup","op":op,"room":origin.room,"id":origin.bot,
                "createdAt":origin.created_at,"seq":origin.seq,"followupId":id});
            self.host.bots_on(host, &request).await
        } else {
            self.followup_here(origin, id, op).await
        }
    }

    pub(super) async fn followup_from(&self, request: &Value, device: &str) -> R<Value> {
        let field = |name: &str| request[name].as_str().unwrap_or_default();
        let origin = GroupOrigin {
            host: Some(device.into()),
            room: field("room").into(),
            bot: field("id").into(),
            created_at: field("createdAt").into(),
            seq: request["seq"].as_u64().unwrap_or_default(),
        };
        let id = field("followupId");
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return fail("Invalid group follow-up.");
        }
        self.followup_here(&origin, id, field("op")).await
    }

    async fn followup_here(&self, origin: &GroupOrigin, id: &str, op: &str) -> R<Value> {
        let stale = || Ok(json!({"accepted":false}));
        let Some(room) = self
            .rooms()
            .find(&origin.room)
            .filter(|r| matches_room(r, origin))
            .cloned()
        else {
            return stale();
        };
        let Some(member) = self
            .room_members_of(&room)
            .into_iter()
            .find(|m| m.id == origin.bot)
        else {
            // The owner still lists the bot. A missing paired roster during reconnect
            // is not evidence that the bot left.
            return fail("Waiting for the group member's host.");
        };
        if member.device != origin.host {
            return stale();
        }
        let post_id = format!("followup-{}-{id}", member.id);
        let receipt = room
            .messages
            .iter()
            .find(|post| post.id == post_id)
            .and_then(|post| {
                post.turns
                    .iter()
                    .find(|t| t.bot == member.id && t.followup.as_deref() == Some(id))
            });
        match op {
            "state" => {
                return Ok(
                    json!({"state":receipt.map(|t| &t.state),"delivered":receipt.is_some_and(|t| t.delivered)}),
                );
            }
            "stop" => {
                self.stop_matching(&room, Some(&member.id), |post, turn| {
                    post.id == post_id && turn.followup.as_deref() == Some(id)
                })
                .await;
                return Ok(json!({}));
            }
            "start" if receipt.is_some() => return Ok(json!({"accepted":true})),
            "start" => {}
            _ => return fail("Invalid group follow-up operation."),
        }
        self.room_writable(&room.id)?;
        let base = room.messages.iter().find(|post| post.seq == origin.seq);
        let at = iso(self.now().max(0.0) as u64);
        let mut turn = turn_of(&member, &at);
        turn.followup = Some(id.into());
        let message = RoomMessage {
            id: post_id,
            author: member.id.clone(),
            name: member.name.clone(),
            at,
            turns: vec![turn],
            hops: base.map_or(0, |post| post.hops),
            root: base.map_or(origin.seq, |post| post.root),
            ..Default::default()
        };
        let inserted = {
            let mut rooms = self.rooms();
            if !rooms
                .find(&room.id)
                .is_some_and(|r| matches_room(r, origin))
            {
                return stale();
            }
            rooms.post_once(&room.id, message)
        };
        if inserted == Some(true) {
            self.room_ask_all(&room.id, &[member]);
            self.bots_changed();
        }
        Ok(json!({"accepted":inserted.is_some()}))
    }

    pub(super) fn followup_input(
        &self,
        id: &str,
        room: &str,
        bot: &str,
        device: Option<&str>,
        mail: &str,
    ) -> R<String> {
        let mut across = self.across();
        let Some(input) = across.followups.iter_mut().find(|input| {
            input.followup_id == id
                && input.origin.room == room
                && input.origin.bot == bot
                && input.origin.host.as_deref() == device
                && input.mail.as_deref().is_none_or(|m| m == mail)
        }) else {
            return fail("No matching group follow-up on this computer.");
        };
        input.mail = Some(mail.into());
        let text = format!(
            "\n\nFollow up on group question #{}. Only your public answer belongs in the room. Keep internal details private.\n\n{}",
            input.origin.seq, input.prompt
        );
        across.save_asked();
        Ok(text)
    }
}
