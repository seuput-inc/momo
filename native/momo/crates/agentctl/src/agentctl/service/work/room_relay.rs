//! An explicit bot-to-bot message can be shown on each side of a group boundary.
//! It is never an ask, a member's reply, a report to the leader or room context.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::messages::report_id;
use super::super::types::{ControlTab, StoredSession};
use super::bots::{holds_home, new_id};
use super::rooms::POST_MAX;
use super::rooms_shared::members_of;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::rooms::{RelayDirection, RoomMessage, RoomRelay};
use crate::aimemory::value::iso;
use crate::schedules::engine::quiet_result;

struct Endpoint {
    id: String,
    name: String,
    chat: String,
}

/// A relay travels first to the member's computer and, only if necessary, from there
/// to its group's computer. Neither step takes a group name or a destination device
/// from the sender. The second request carries no session reference.
#[derive(Serialize, Deserialize)]
struct Relay {
    key: String,
    member: String,
    peer: String,
    direction: RelayDirection,
    text: String,
}

fn is_chat(bot: &BotRecord, chat: &str) -> bool {
    bot.is_home(chat) || bot.room_chat(chat).is_some_and(|id| bot.has_session(&id))
}

impl AgentControl {
    fn relay_peer_name(&self, device: &str, id: &str) -> Option<String> {
        // IDs can coincide on two computers with copied profiles. A group stores
        // only a member ID, so never project from a conflicting identity.
        if self.bots().all().iter().any(|bot| bot.id == id) {
            return None;
        }
        let across = self.across();
        let mut matches = across
            .copies
            .bot_rows()
            .filter(|(_, _, row)| row["id"] == id);
        let (host, _, row) = matches.next()?;
        if host != device || matches.next().is_some() {
            return None;
        }
        Some(row["name"].as_str()?.to_owned())
    }

    fn relay_endpoint(&self, tab: &ControlTab) -> Option<Endpoint> {
        let chat = tab.session_path.as_deref()?;
        if let Some(device) = tab.device.as_deref() {
            let row = self.across().copies.bot_in_folder(device, &tab.cwd)?;
            let now = row["sessionAliases"][chat].as_str().unwrap_or(chat);
            let room = row["roomChats"]
                .as_array()
                .is_some_and(|list| list.iter().any(|id| id == now));
            let path = if room {
                now
            } else {
                let home = row["home"].as_str()?;
                if now != home
                    && !holds_home(
                        tab,
                        &StoredSession {
                            path: home.to_owned(),
                            device: tab.device.clone(),
                            ..Default::default()
                        },
                    )
                {
                    return None;
                }
                home
            };
            return Some(Endpoint {
                id: row["id"].as_str()?.to_owned(),
                name: row["name"].as_str()?.to_owned(),
                chat: path.to_owned(),
            });
        }
        let bots = self.bots();
        let bot = bots.of_folder(&tab.cwd)?;
        is_chat(bot, chat).then(|| Endpoint {
            id: bot.id.clone(),
            name: bot.name.clone(),
            chat: chat.to_owned(),
        })
    }

    /// Called only on fresh acceptance. Use the unwrapped body, never the prompt,
    /// dispatch, attachments, transcript, or report metadata. A failed display on
    /// an old or unreachable host must never cause a second send.
    pub(in crate::agentctl::service) fn relay_bot_message(
        &self,
        caller: &ControlTab,
        target: &ControlTab,
        body: &str,
        receipt: Option<&str>,
    ) {
        let (Some(from), Some(to)) = (self.relay_endpoint(caller), self.relay_endpoint(target))
        else {
            return;
        };
        if from.id == to.id || body.trim().is_empty() || quiet_result(body) {
            return;
        }
        let key = receipt.filter(|id| !id.is_empty()).map_or_else(
            || new_id("send"),
            |id| report_id(&[&from.id, &to.id, &from.chat, &to.chat, id]),
        );
        let mut text = body.to_owned();
        if let Some((at, _)) = text.char_indices().nth(POST_MAX) {
            text.truncate(at);
            text.pop();
            text.push('…');
        }
        for (tab, member, peer, direction) in [
            (caller, &from, &to, RelayDirection::Outgoing),
            (target, &to, &from, RelayDirection::Incoming),
        ] {
            let relay = Relay {
                key: key.clone(),
                member: member.id.clone(),
                peer: peer.id.clone(),
                direction,
                text: text.clone(),
            };
            if let Some(device) = &tab.device {
                let notice = json!({"action":"roomRelay", "chat":member.chat, "relay":relay});
                self.send_relay_notice(device, notice);
            } else {
                let _ = self.show_relay(relay, &peer.name, &member.chat);
            }
        }
    }

    // The message has already been accepted. Never hold a receiver's send lane
    // while waiting for the group host (possibly the originating computer).
    fn send_relay_notice(&self, device: &str, notice: Value) {
        let (control, device) = (self.clone(), device.to_owned());
        tokio::spawn(async move {
            let _ = control.host.bots_on(&device, &notice).await;
        });
    }

    pub(super) fn relay_from(&self, request: &Value, device: &str) -> R<Value> {
        let invalid = || Fail::Tool("Invalid external bot message.".into());
        let relay: Relay =
            serde_json::from_value(request["relay"].clone()).map_err(|_| invalid())?;
        if relay.member == relay.peer
            || [&relay.key, &relay.member, &relay.peer]
                .iter()
                .any(|id| id.is_empty() || id.len() > 200)
            || relay.text.trim().is_empty()
            || quiet_result(&relay.text)
            || relay.text.chars().count() > POST_MAX
        {
            return Err(invalid());
        }
        if request["action"] == "roomRelayPost" {
            let room = request["room"].as_str().ok_or_else(invalid)?;
            let name = request["peerName"]
                .as_str()
                .filter(|name| {
                    !name.trim().is_empty()
                        && name.len() <= 512
                        && !name.chars().any(char::is_control)
                })
                .ok_or_else(invalid)?;
            self.post_relay(room, Some(device), relay, name)?;
        } else {
            let chat = request["chat"].as_str().ok_or_else(invalid)?;
            // A paired host can speak for its own bots only, never by display name.
            let peer = self
                .relay_peer_name(device, &relay.peer)
                .ok_or_else(invalid)?;
            self.show_relay(relay, &peer, chat)?;
        }
        Ok(json!({"received":true}))
    }

    fn show_relay(&self, relay: Relay, peer_name: &str, chat: &str) -> R<()> {
        let bot = self.bot_by_id(&relay.member)?;
        if !is_chat(&bot, chat) {
            return fail("Unknown bot chat.");
        }
        // Don't fan a private message out to ambiguous legacy memberships.
        let mut groups: Vec<_> = self
            .rooms()
            .all()
            .iter()
            .filter(|r| r.members.contains(&relay.member))
            .map(|r| {
                (
                    None,
                    r.id.clone(),
                    r.members.contains(&relay.peer),
                    r.threads.get(&relay.member).cloned(),
                )
            })
            .collect();
        groups.extend(self.across().copies.rooms_of(&relay.member).filter_map(
            |(host, _, room)| {
                Some((
                    Some(host.to_owned()),
                    room["id"].as_str()?.to_owned(),
                    members_of(room).any(|id| id == relay.peer),
                    room["threads"][&relay.member].as_str().map(str::to_owned),
                ))
            },
        ));
        let [(device, room, false, thread)] = &groups[..] else {
            return Ok(());
        };
        // Old room chats survive a move. They never write to a new group.
        if !bot.is_home(chat)
            && bot.room_chat(chat) != thread.as_deref().and_then(|path| bot.room_chat(path))
        {
            return Ok(());
        }
        if let Some(device) = device {
            let notice =
                json!({"action":"roomRelayPost","room":room,"peerName":peer_name,"relay":relay});
            self.send_relay_notice(device, notice);
            Ok(())
        } else {
            self.post_relay(room, None, relay, peer_name)
        }
    }

    fn post_relay(&self, room: &str, device: Option<&str>, relay: Relay, peer_name: &str) -> R<()> {
        self.room_writable(room)?;
        let name = match device {
            None => self.bot_by_id(&relay.member)?.name,
            Some(host) => self
                .relay_peer_name(host, &relay.member)
                .ok_or_else(|| Fail::Tool("Unknown group member.".into()))?,
        };
        let mut rooms = self.rooms();
        let Some(record) = rooms
            .find(room)
            .filter(|r| r.id == room && r.members.contains(&relay.member))
        else {
            return fail("That bot is not in the group.");
        };
        if record.members.contains(&relay.peer) {
            return Ok(());
        }
        let message = RoomMessage {
            id: format!(
                "relay-{}",
                report_id(&[&relay.member, &relay.peer, &relay.key])
            ),
            at: iso(self.now().max(0.0) as u64),
            author: relay.member,
            name,
            text: relay.text,
            relay: Some(RoomRelay {
                direction: relay.direction,
                peer: peer_name.to_owned(),
            }),
            ..RoomMessage::default()
        };
        let posted = rooms.post_once(room, message);
        drop(rooms);
        if posted == Some(true) {
            self.bots_changed();
        }
        Ok(())
    }
}
