//! Bind the owner's confirmation to exact device and bot ids, including the groups
//! that will release members. A name is never a fallback for an absent bot id.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::rooms_shared::{members_of, takes_from};
use super::{AgentControl, Fail, R, RoomRecord, fail};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub id: String,
    pub target: String,
    pub mapping: BTreeMap<String, String>,
    pub leader: String,
    /// IDs that change host without changing identity. Retained local and
    /// remote members are not a transfer just because they map to themselves.
    #[serde(
        default,
        rename = "moveBots",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    pub move_bots: BTreeSet<String>,
    /// Source paths are opaque labels on a different OS. Null means an
    /// explicitly disconnected project, permitted only for a paused bot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projects: BTreeMap<String, Option<String>>,
    /// Two existing members keep separate historical identities. Only the
    /// source stops taking new turns once the transfer has been published.
    #[serde(default)]
    pub roles: BTreeMap<String, String>,
    pub paused: BTreeSet<String>,
    pub release: Vec<String>,
}

impl Plan {
    pub fn check(&self, members: &[String]) -> R<()> {
        let valid =
            |s: &String| !s.trim().is_empty() && s.len() <= 200 && !s.contains(char::is_control);
        let ids = self.mapping.values().collect::<BTreeSet<_>>();
        if members.is_empty()
            || members.len() > crate::agentctl::journal::rooms::MEMBERS_MAX
            || members.len() != self.mapping.len()
            || members.iter().collect::<BTreeSet<_>>() != self.mapping.keys().collect()
            || ids.len() != members.len()
            || !ids.contains(&self.leader)
            || self.release.len() != self.release.iter().collect::<BTreeSet<_>>().len()
            || ![&self.id, &self.target]
                .into_iter()
                .chain(self.mapping.keys())
                .chain(ids)
                .chain(&self.release)
                .all(valid)
        {
            return fail("Choose one unique bot for every member and a leader on the destination.");
        }
        if !self.move_bots.is_empty()
            && (!self.roles.is_empty()
                || !self.release.is_empty()
                || !self.move_bots.contains(&self.leader)
                || self.paused.contains(&self.leader)
                || self.mapping.iter().any(|(a, b)| a != b)
                || self
                    .move_bots
                    .iter()
                    .any(|id| !self.mapping.contains_key(id)))
        {
            return fail("Keep existing identities and choose an active moving leader.");
        }
        if self.move_bots.is_empty() && !self.projects.is_empty() {
            return fail("Project bindings require a bot transfer.");
        }
        let mut targets = BTreeSet::new();
        for (old, new) in &self.roles {
            if old == new
                || self.mapping.get(old) != Some(old)
                || self.mapping.get(new) != Some(new)
                || self.roles.contains_key(new)
                || !targets.insert(new)
                || old == &self.leader
            {
                return fail("Choose a different existing member for each role.");
            }
        }
        if self
            .paused
            .iter()
            .any(|id| !self.mapping.contains_key(id) && !self.mapping.values().any(|v| v == id))
        {
            return fail("A required paused member is missing.");
        }
        Ok(())
    }

    // Keep the original journal row in the signed-off snapshot for exact parking
    // and rollback. Project only after checking omissions against the roster.
    pub(super) fn current(&self, room: &RoomRecord) -> RoomRecord {
        let mut current = room.clone();
        for id in &room.members {
            if !self.mapping.contains_key(id) {
                current.drop_member(id);
            }
        }
        current
    }

    pub fn active(&self, room: &RoomRecord) -> (RoomRecord, BTreeMap<String, String>) {
        let mut incoming = self.current(room);
        incoming.members.retain(|id| !self.roles.contains_key(id));
        // The source thread remains in the immutable snapshot and in the
        // owner's history. Never send to an unrelated same-named session.
        incoming
            .threads
            .retain(|id, _| self.mapping.get(id).is_none_or(|mapped| mapped == id));
        let mut mapping = self.mapping.clone();
        mapping.retain(|key, _| !self.roles.contains_key(key));
        (incoming, mapping)
    }
}

impl AgentControl {
    /// Check both views independently. Transferring membership still requires a device grant
    /// even though messaging is open to all paired computers. Never broaden reach or unpause a bot.
    pub(super) fn transfer_roster(&self, plan: &Plan, source: Option<&str>) -> R<String> {
        let peer = source.unwrap_or(&plan.target);
        let local = self.bots().all().to_vec();
        let across = self.across();
        let copies = &across.copies;
        if !copies
            .host(peer)
            .is_some_and(|copy| copy.online && copy.rooms.is_some())
            || copies.current_bots(peer).is_none()
        {
            return fail("Connect both computers and update Momo before moving the group.");
        }
        let mut rows = Vec::new();
        for (old, new) in &plan.mapping {
            let here = if source.is_some() { new } else { old };
            let there = if source.is_some() { old } else { new };
            let bot = local.iter().find(|bot| bot.id == *here);
            let remote = copies
                .bot_rows()
                .find(|(id, _, row)| *id == peer && row["id"] == *there);
            let ambiguous = |id: &str| {
                copies.bot_rows().any(|(host, _, row)| {
                    row["id"] == id && (host != peer || local.iter().any(|bot| bot.id == id))
                })
            };
            let conflict = copies.rooms().any(|(device, _, room)| {
                let allowed = device == peer
                    && if source.is_some() {
                        room["id"] == plan.id
                    } else {
                        plan.release.iter().any(|id| room["id"] == *id)
                    };
                !allowed && members_of(room).any(|id| id == new)
            });
            if conflict {
                return fail("A mapped bot belongs to another paired group.");
            }
            // Once sealed, a moving bot disappears from the source's paired feed.
            // Its identity is bound to the approved snapshot, never to a new local bot.
            if source.is_some() && plan.move_bots.contains(old) {
                if ambiguous(old)
                    || bot.is_some()
                    || remote.is_some_and(|(_, _, row)| row["paused"] != plan.paused.contains(old))
                {
                    return fail("The moving bot's owner or pause state changed.");
                }
                rows.push(json!([old, plan.paused.contains(old)]));
                continue;
            }
            if ambiguous(old)
                || ambiguous(new)
                || (old != new && (bot.is_none() || remote.is_none()))
                || (old == new && bot.is_none() && remote.is_none())
            {
                return fail(
                    "A mapped bot is missing or its id belongs to more than one computer.",
                );
            }
            let on_target = if source.is_some() {
                bot.is_some()
            } else {
                remote.is_some()
            };
            if plan.roles.contains_key(old) && on_target
                || plan.roles.values().any(|id| id == new) && !on_target
            {
                return fail(
                    "Roles must move from a source bot to an existing destination member.",
                );
            }
            let moving = plan.move_bots.contains(old);
            if moving && on_target {
                return fail("Only the current owner can transfer a bot.");
            }
            if new == &plan.leader && !on_target && !moving {
                return fail("Choose a leader on the destination computer.");
            }
            if let Some(bot) = bot {
                if plan.paused.contains(here) != bot.paused {
                    return fail("Confirm the current pause state of every member.");
                }
                if let Some(other) = plan.roles.iter().find_map(|(a, b)| {
                    if source.is_some() {
                        (b == here).then_some(a)
                    } else {
                        (a == here).then_some(b)
                    }
                }) {
                    let paired = copies
                        .bot_rows()
                        .find(|(device, _, row)| *device == peer && row["id"] == *other);
                    if !paired.is_some_and(|(_, _, row)| row["paused"] == bot.paused) {
                        return fail(
                            "Both role holders must have matching, confirmed pause settings.",
                        );
                    }
                }
                if !takes_from(bot, peer) {
                    return fail(format!("{} does not allow this paired computer.", bot.name));
                }
                if source.is_some() && new == &plan.leader && bot.paused {
                    return fail("The selected leader is paused.");
                }
                if old != new
                    && let Some((_, _, row)) = remote
                    && row["paused"] != bot.paused
                {
                    return fail("Mapped bots must have the same paused state.");
                }
                rows.push(json!([
                    bot.id,
                    bot.name,
                    bot.paused,
                    bot.reach,
                    bot.all_paired
                ]));
            }
            if let Some((_, _, row)) = remote {
                if row["paused"] != plan.paused.contains(there) {
                    return fail("Confirm the current pause state of every paired member.");
                }
                rows.push(json!([row["id"], row["name"], row["paused"]]));
            }
        }
        Ok(momo_base::sha256_hex(json!(rows).to_string().as_bytes()))
    }

    pub(super) fn check_shared_source(&self, plan: &Plan, room: &serde_json::Value) -> R<()> {
        let members: Vec<String> = super::decode(room["members"].clone())?;
        let Some(roster) = room["roster"].as_array() else {
            return plan.check(&members);
        };
        self.check_transfer_members(plan, &members, roster)
    }

    // The owner's roster includes third computers the receiver may not know.
    // Check exact ids on this computer and all cached hosts, even offline.
    pub(super) fn check_transfer_members(
        &self,
        plan: &Plan,
        members: &[String],
        roster: &[serde_json::Value],
    ) -> R<()> {
        if members.len() <= plan.mapping.len()
            || members.len() > crate::agentctl::journal::rooms::MEMBERS_MAX
        {
            return plan.check(members);
        }
        let mut current = members.to_vec();
        let local = self
            .bots()
            .linked()
            .ok_or_else(|| Fail::other("Cannot verify the local bot registry."))?
            .map(|bot| bot.id.clone())
            .collect::<BTreeSet<_>>();
        let across = self.across();
        current.retain(|id| {
            // Mapped owners are verified by transfer_roster, including a sealed
            // bot that no longer appears in the source feed during activation.
            plan.mapping.contains_key(id)
                || local.contains(id)
                || roster.iter().any(|row| row["id"] == *id)
                || across.copies.bot_rows().any(|(_, _, bot)| bot["id"] == *id)
        });
        plan.check(&current)
    }

    pub(super) fn transfer_source(&self, plan: &Plan) -> R<RoomRecord> {
        let rooms = self.rooms();
        let room = rooms.export_room(&plan.id).map_err(Fail::other)?;
        if rooms.all().iter().any(|other| {
            other.id != plan.id && plan.mapping.values().any(|id| other.members.contains(id))
        }) {
            return fail("A mapped bot belongs to another group on the source computer.");
        }
        drop(rooms);
        self.check_transfer_members(plan, &room.members, &[])?;
        Ok(room)
    }
}

impl AgentControl {
    pub(super) fn destination(
        &self,
        peer: &str,
        plan: &Plan,
        name: &str,
    ) -> R<(String, Vec<String>)> {
        let roster = self.transfer_roster(plan, Some(peer))?;
        self.check_transfer_work(plan, true)?;
        let rooms = self.rooms();
        let mut releases = Vec::new();
        let mut warnings = Vec::new();
        for room in rooms.all() {
            if room.id == plan.id || room.name.to_lowercase() == name.to_lowercase() {
                return fail(
                    "A destination group has the same id or name. Resolve the conflict before moving.",
                );
            }
            let leaving: Vec<_> = room
                .members
                .iter()
                .filter(|bot| plan.mapping.values().any(|id| id == *bot))
                .collect();
            if leaving.is_empty() {
                continue;
            }
            if !plan.release.contains(&room.id) {
                return fail(format!(
                    "Confirm releasing mapped members from {} ({}).",
                    room.name, room.id
                ));
            }
            if room.open_turns(None).next().is_some() {
                return fail("A group releasing members is still active.");
            }
            warnings.push(format!(
                "{} ({}): {} member(s) will leave. The group history stays.",
                room.name,
                room.id,
                leaving.len()
            ));
            releases.push(rooms.export_room(&room.id).map_err(Fail::other)?);
        }
        if releases.len() != plan.release.len()
            || !plan
                .release
                .iter()
                .all(|id| releases.iter().any(|room| room.id == *id))
        {
            return fail("The groups releasing members have changed. Preview the transfer again.");
        }
        let bytes = serde_json::to_vec(&(plan, name, roster, releases))
            .map_err(|_| Fail::other("Invalid release plan."))?;
        Ok((momo_base::sha256_hex(&bytes), warnings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_keeps_seven_ids_and_distinguishes_two_residents() {
        let members: Vec<String> = (0..7).map(|n| format!("member-{n}")).collect();
        let mapping: BTreeMap<_, _> = members.iter().map(|id| (id, id)).collect();
        let mut plan: Plan =
            serde_json::from_value(json!({"id":"group","target":"mac","leader":members[0],
            "mapping":mapping,"paused":[members[4]],"release":[],"moveBots":&members[..5]}))
            .unwrap();
        plan.check(&members).unwrap();
        let mut room = RoomRecord {
            id: plan.id.clone(),
            members: members.clone(),
            ..Default::default()
        };
        for id in &members {
            room.threads.insert(id.clone(), format!("chat-{id}"));
        }
        assert_eq!(plan.active(&room).0, room);
        assert!(!plan.move_bots.contains(&members[5]));
        assert!(!plan.move_bots.contains(&members[6]));
        for i in [4, 5, 6] {
            plan.leader = members[i].clone();
            assert!(plan.check(&members).is_err());
        }
        plan.leader = members[0].clone();
        plan.roles.insert(members[0].clone(), members[1].clone());
        assert!(plan.check(&members).is_err());
        plan.roles.clear();
        plan.mapping
            .insert(members[1].clone(), "replacement".into());
        assert!(plan.check(&members).is_err());
    }
}
