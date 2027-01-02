//! A bot can create a group with itself in it or append one member to a group it belongs to.
//! Never give it the owner's roomUpdate, which can also remove members and change the leader.

use futures_util::future::try_join_all;
use serde_json::{Value, json};

use super::super::super::host::HostState;
use super::super::bots::BotConsent;
use super::super::bots_share::Kind;
use super::super::capabilities::current;
use super::super::rooms_shared::members_of;
use super::{
    AgentControl, ControlTab, Fail, Member, R, RoomArgs, Rooms, check_name, check_size, fail,
    group_name, refuse,
};

/// A bot or group shown to the owner. Keep its identity pinned across confirmation and peer requests.
#[derive(PartialEq)]
pub(super) struct Selection {
    pub(super) id: String,
    name: String,
    host: Option<(String, String)>,
}

impl Selection {
    fn local(id: &str, name: &str) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            host: None,
        }
    }

    pub(super) fn device(&self) -> Option<&str> {
        self.host.as_ref().map(|(id, _)| id.as_str())
    }

    fn label(&self) -> String {
        match &self.host {
            Some((_, host)) => format!("{}@{host}", self.name),
            None => self.name.clone(),
        }
    }

    fn can_append(&self, rooms: &Rooms, actor: &str, member: &str) -> R<bool> {
        let Some(room) = rooms.find(&self.id).filter(|room| {
            room.id == self.id
                && room.name == self.name
                && room.members.iter().any(|id| id == actor)
        }) else {
            return refuse(super::GONE, "The group or your membership changed.");
        };
        if room.members.iter().any(|id| id == member) {
            return Ok(false);
        }
        check_size(room.members.len() + 1)?;
        Ok(true)
    }
}

impl AgentControl {
    pub(super) fn current_room_author(
        &self,
        state: &HostState,
        caller: &ControlTab,
        bot: Option<&str>,
    ) -> bool {
        current(state, caller)
            && state.tabs.iter().any(|tab| {
                tab.tab_id == caller.tab_id
                    && tab.status.is_up()
                    && !tab.agent_worker
                    && tab.session_generation == caller.session_generation
                    && tab.bot_chat_id.as_deref().is_none_or(|id| Some(id) == bot)
            })
            && caller
                .session_path
                .as_deref()
                .is_none_or(|path| state.deleted_at_path(path, None).is_none())
            && !self.worker_revoked(caller)
            && !self.native_worker(caller)
    }

    pub(super) fn room_author(&self, caller: &ControlTab, bot: &Member) -> R<()> {
        if bot.device.is_some()
            || !self.current_room_author(&self.host.state(), caller, Some(&bot.id))
            || !self.item_assigner(caller, &bot.id)
        {
            return fail(
                "Only a current bot chat can create a group, invite a member or read a group board.",
            );
        }
        Ok(())
    }

    /// Use the same local-first addressing as a message to bot:Name or bot:Name@device.
    fn candidate(&self, key: &str) -> R<Selection> {
        let key = key.trim();
        let unknown = || Fail::Tool(format!("No bot \"{key}\"."));
        let (name, device) = match key.rsplit_once('@') {
            Some((name, device)) if !name.is_empty() && !device.is_empty() => (name, Some(device)),
            None if !key.is_empty() => (key, None),
            _ => return Err(unknown()),
        };
        if device.is_none()
            && let Some(bot) = self.bots().find(name)
        {
            if bot.moving.is_some() {
                return fail("The bot's folder is moving. Try again after it finishes.");
            }
            return Ok(Selection::local(&bot.id, &bot.name));
        }
        let across = self.across();
        let rows = || {
            across.copies.bot_rows().filter(|(id, host, _)| {
                device
                    .is_none_or(|key| key == *id || key.to_lowercase() == host.name.to_lowercase())
            })
        };
        let (id, host, bot) = match rows().find(|(_, _, bot)| bot["id"] == name) {
            Some(found) => found,
            None => {
                let wanted = name.to_lowercase();
                let mut matches = rows().filter(|(_, _, bot)| {
                    bot["name"]
                        .as_str()
                        .is_some_and(|label| label.to_lowercase() == wanted)
                });
                let found = matches.next().ok_or_else(unknown)?;
                if matches.next().is_some() {
                    return fail(format!(
                        "Several bots match \"{key}\". Use a bot id or name@device."
                    ));
                }
                found
            }
        };
        let bot_id = bot["id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(unknown)?;
        // The journal stores just the id. Never add an id that would route to a different bot.
        if across
            .copies
            .owners(Kind::Bots, bot_id)
            .any(|other| other != id)
        {
            return fail("That bot id belongs to more than one computer.");
        }
        let selection = Selection {
            id: bot_id.to_owned(),
            name: bot["name"].as_str().ok_or_else(unknown)?.to_owned(),
            host: Some((id.to_owned(), host.name.clone())),
        };
        drop(across);
        if self.bots().find(&selection.id).is_some() {
            return fail("That paired bot's id also identifies a bot on this computer.");
        }
        Ok(selection)
    }

    fn check_selection(&self, member: &Selection) -> R<()> {
        if self.candidate(&member.id)? != *member {
            return fail("The selected bot changed. Check the group and its members again.");
        }
        self.selection_online(member)
    }

    pub(super) fn selection_online(&self, selection: &Selection) -> R<()> {
        if let Some((device, host)) = &selection.host
            && !self
                .across()
                .copies
                .host(device)
                .is_some_and(|copy| copy.online)
        {
            return fail(format!("{host} is offline."));
        }
        Ok(())
    }

    /// A read-only question over host.bots.command. Only the target host knows which authenticated
    /// device is asking and whether the bot can join its group. Never open a Home or send mail.
    pub(in crate::agentctl::service::work) fn room_can_join(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let Some(id) = request["id"]
            .as_str()
            .filter(|id| !device.is_empty() && !id.is_empty())
        else {
            return fail("A paired computer and a bot id are required.");
        };
        let name = {
            let bots = self.bots();
            let Some(bot) = bots
                .find(id)
                .filter(|bot| bot.id == id && bot.moving.is_none())
            else {
                return fail("That bot is gone.");
            };
            Self::check_peer_access(bot, device, Some(device_name))?;
            // A third computer may be the inviter. This can only add a restriction.
            if let Some(inviter) = request["also"].as_str() {
                Self::check_peer_access(bot, inviter, None)?;
            }
            bot.name.clone()
        };
        self.free_for(
            Some(device),
            request["room"].as_str().unwrap_or(""),
            &[id.to_owned()],
        )?;
        Ok(json!({ "id": id, "name": name }))
    }

    async fn check_candidate(
        &self,
        member: &Selection,
        room: &str,
        inviter: Option<&str>,
    ) -> R<()> {
        let Some((device, host)) = &member.host else {
            return Ok(());
        };
        let also = inviter.filter(|id| *id != device);
        let request =
            json!({ "action": "roomCanJoin", "id": member.id, "room": room, "also":also });
        let answer = self.host.bots_on(device, &request).await?;
        if let Some(reason) = answer.get("refused") {
            return fail(
                reason
                    .as_str()
                    .unwrap_or("The paired computer declined this invitation."),
            );
        }
        if answer["id"] != member.id || answer["name"] != member.name {
            return fail(format!(
                "{host} could not confirm that {} can join.",
                member.name
            ));
        }
        Ok(())
    }

    /// A peer's past questions grant no membership. Only its current shared roster can locate a
    /// group, and the host that owns it checks the caller again before appending.
    pub(super) fn member_group(
        &self,
        key: Option<&str>,
        actor: &str,
    ) -> R<(Selection, Vec<String>)> {
        let matches = |id: &str, name: &str| {
            key.is_none_or(|key| id == key || name.to_lowercase() == key.to_lowercase())
        };
        let mut groups = Vec::new();
        for room in self.rooms().all() {
            if room.members.iter().any(|id| id == actor) && matches(&room.id, &room.name) {
                groups.push((Selection::local(&room.id, &room.name), room.members.clone()));
            }
        }
        for (device, host, room) in self.across().copies.rooms_of(actor) {
            let (Some(id), Some(name)) = (room["id"].as_str(), room["name"].as_str()) else {
                continue;
            };
            if matches(id, name) {
                let mut group = Selection::local(id, name);
                group.host = Some((device.to_owned(), host.to_owned()));
                groups.push((group, members_of(room).map(str::to_owned).collect()));
            }
        }
        if let Some(key) = key
            && groups.iter().any(|(group, _)| group.id == key)
        {
            groups.retain(|(group, _)| group.id == key);
        }
        let Some((group, members)) = groups.pop() else {
            return fail(key.map_or_else(
                || "You are in no group.".to_owned(),
                |key| format!("You are in no group \"{key}\"."),
            ));
        };
        if !groups.is_empty() {
            return fail("Several groups match. Use a unique room id or group name.");
        }
        Ok((group, members))
    }

    fn invite_group(&self, key: &str, actor: &str, target: &str) -> R<(Selection, bool)> {
        let (group, members) = self.member_group(Some(key), actor)?;
        let present = members.iter().any(|id| id == target);
        if !present {
            check_size(members.len() + 1)?;
        }
        Ok((group, present))
    }

    /// Only append, under the journal lock. A pending approval must never undo an edit.
    fn append_member(&self, group: &Selection, actor: &str, member: &Selection) -> R<bool> {
        {
            let mut rooms = self.rooms_for(None, &group.id, std::slice::from_ref(&member.id))?;
            if !group.can_append(&rooms, actor, &member.id)? {
                return Ok(false);
            }
            rooms.change(&group.id, |r| r.members.push(member.id.clone()));
        }
        self.review_questions();
        self.bots_changed();
        Ok(true)
    }

    /// An invitation from a bot on a paired computer. Its link determines whose bot may ask.
    /// A paired request never supplies a replacement roster, a leader or any bot settings.
    pub(in crate::agentctl::service::work) async fn room_invite_from(
        &self,
        request: &Value,
        device: &str,
        device_name: &str,
    ) -> R<Value> {
        let text = |key: &str| request[key].as_str().unwrap_or_default();
        let actor = self.candidate(text("actor"))?;
        if device.is_empty() || actor.device() != Some(device) || actor.id != text("actor") {
            return fail("Only a member on the requesting computer can invite a bot.");
        }
        let member = self.candidate(text("bot"))?;
        let expected = if request["yours"] == true {
            None
        } else {
            Some(request["device"].as_str().unwrap_or(device))
        };
        if member.device() != expected || member.id != text("bot") || member.name != text("botName")
        {
            return fail("The selected bot changed.");
        }
        let group = Selection::local(text("id"), text("name"));
        if !group.can_append(&self.rooms(), &actor.id, &member.id)? {
            return Ok(json!({"room":group.id,"added":false}));
        }
        // Confirm that the actor is still reachable on the authenticated peer. On a third host
        // the new member must allow both the group host and the inviting peer.
        tokio::try_join!(
            self.check_candidate(&actor, &group.id, None),
            self.check_candidate(&member, &group.id, Some(device))
        )?;
        let _lifecycle = self.bot_moves.read().await;
        self.check_selection(&actor)?;
        self.check_selection(&member)?;
        if member.host.is_none() {
            Self::check_peer_access(&self.bot_named(&member.id)?, device, Some(device_name))?;
        }
        let added = self.append_member(&group, &actor.id, &member)?;
        Ok(json!({"room":group.id,"added":added}))
    }

    async fn invite_on(
        &self,
        group: &Selection,
        device: &str,
        actor: &str,
        member: &Selection,
    ) -> R<bool> {
        let request = json!({
            "action":"roomInvite", "id":group.id, "name":group.name, "actor":actor,
            "bot":member.id, "botName":member.name,
            "yours":member.device() == Some(device), "device":member.device()
        });
        let reply = self.room_command_on(device, request).await?;
        if reply["room"] != group.id {
            return fail("The paired computer did not confirm the selected group.");
        }
        reply["added"]
            .as_bool()
            .ok_or_else(|| Fail::Tool("The invitation was not confirmed.".into()))
    }

    pub(super) async fn room_membership(
        &self,
        caller: &ControlTab,
        bot: &Member,
        args: &RoomArgs,
    ) -> R<String> {
        self.room_author(caller, bot)?;
        let mut members = Vec::new();
        let (group, leader) = if args.action == "create" {
            let name = group_name(args.name.as_deref().unwrap_or_default())?;
            check_name(&self.rooms(), name, "")?;
            members.push(self.candidate(&bot.id)?);
            for key in args.members.iter().flatten() {
                let member = self.candidate(key)?;
                if !members.contains(&member) {
                    members.push(member);
                }
            }
            check_size(members.len())?;
            let leader = match &args.leader {
                None => 0,
                Some(key) => {
                    let lead = self.candidate(key)?;
                    members
                        .iter()
                        .position(|member| member == &lead)
                        .ok_or_else(|| {
                            Fail::Tool("The leader must be a member of the new group.".into())
                        })?
                }
            };
            (Selection::local("", name), Some(leader))
        } else {
            let key = args.room.as_deref().unwrap_or_default().trim();
            let member = self.candidate(args.bot.as_deref().unwrap_or_default())?;
            let (group, present) = self.invite_group(key, &bot.id, &member.id)?;
            if present {
                return Ok(format!(
                    "{} is already in {}.",
                    member.label(),
                    group.label()
                ));
            }
            members.push(member);
            (group, None)
        };
        let ids: Vec<_> = members.iter().map(|bot| bot.id.clone()).collect();
        self.free_for(group.device(), &group.id, &ids)?;
        self.selection_online(&group)?;
        if let Some((device, host)) = &group.host {
            Self::check_peer_access(&self.bot_named(&bot.id)?, device, Some(host))?;
        }
        let name = group.label();
        let labels = members.iter().map(Selection::label).collect::<Vec<_>>();
        let listing = labels.join(", ");
        let declined =
            "The user declined the group change. Do not ask again unless they tell you to.";
        let check = || {
            try_join_all(
                members
                    .iter()
                    .filter(|member| member.device() != group.device())
                    .map(|member| self.check_candidate(member, &group.id, None)),
            )
        };
        for member in &members {
            self.check_selection(member)?;
        }
        // Do not ask the owner to approve an unavailable bot. Check again if the card took time.
        check().await?;
        self.room_author(caller, bot)?;
        let consent = if let Some(index) = leader {
            self.confirm_bot_change(
                caller,
                "roomCreateTitle",
                "roomCreateMessage",
                &[
                    ("name", &name),
                    ("members", &listing),
                    ("leader", &labels[index]),
                ],
            )
            .await?
        } else {
            self.confirm_bot_change(
                caller,
                "roomInviteTitle",
                "roomInviteMessage",
                &[("name", &name), ("bot", &labels[0])],
            )
            .await?
        };
        match consent {
            BotConsent::Declined => return Ok(declined.into()),
            BotConsent::Confirmed => {
                check().await?;
            }
            BotConsent::Managed => {}
        }
        let lifecycle = self.bot_moves.read().await;
        self.room_author(caller, bot)?;
        if consent == BotConsent::Managed && !self.host.state().manage_enabled {
            return fail("Agent session management was switched off. Request the change again.");
        }
        for member in &members {
            self.check_selection(member)?;
        }
        if let Some(index) = leader {
            let mode = format!("bot:{}", ids[index]);
            let id = self.create_room(group.name, ids, Some(mode))?;
            return Ok(format!(
                "Created {name} (room {id}) with {listing}. {} leads.",
                labels[index]
            ));
        }

        let added = if let Some((device, host)) = &group.host {
            Self::check_peer_access(&self.bot_named(&bot.id)?, device, Some(host))?;
            drop(lifecycle);
            self.invite_on(&group, device, &bot.id, &members[0]).await?
        } else {
            self.append_member(&group, &bot.id, &members[0])?
        };
        if !added {
            return Ok(format!("{} is already in {name}.", labels[0]));
        }
        Ok(format!(
            "Invited {} to {name} (room {}).",
            labels[0], group.id
        ))
    }
}
