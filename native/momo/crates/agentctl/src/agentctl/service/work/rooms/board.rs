//! The group owner resolves the roster. Only it fans out to member hosts, once per
//! computer. A cached room can locate the owner, never authorize a board read.

use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::super::ptc::{self, OpStatus};
use super::super::super::sessions::queue::item_starts;
use super::super::super::types::ItemArgs;
use super::super::items::{active_reviews, active_workers, board_item};
use super::super::rooms_shared::members_of;
use super::{AgentControl, ControlTab, Fail, MEMBERS_MAX, Member, R, fail};
use crate::agentctl::journal::items::ItemRecord;

const CHANGED: &str = "The group or your membership changed. Check momo_room list.";
const UNAVAILABLE: &str =
    "The group board is unavailable. Check the group owner's connection and Momo version.";

#[derive(Serialize, Deserialize)]
struct Filter {
    item: Option<String>,
    status: Option<String>,
}

impl Filter {
    fn matches(&self, item: &ItemRecord) -> bool {
        if let Some(key) = &self.item {
            return item.id == *key
                || key.trim_start_matches('#').parse::<u32>() == Ok(item.number);
        }
        match &self.status {
            Some(status) => item.bot_status() == status,
            None => item.is_open(),
        }
    }
}

// Explicit projection on both sides of a link. No worker receipts, session paths,
// links, images, mail, answers, or event history in the group view.
#[derive(Serialize, Deserialize)]
struct Row {
    bot: String,
    id: String,
    number: u32,
    version: u32,
    title: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_workers: Option<usize>,
    done_means: Option<String>,
    wait: Option<String>,
    until: Option<String>,
    after: Option<String>,
    ask: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Owner {
    bot: String,
    name: String,
    device: Option<String>,
    availability: String,
}

#[derive(Serialize, Deserialize)]
struct Board {
    room: String,
    members: Vec<Owner>,
    items: Vec<Row>,
}

impl AgentControl {
    fn local_rows(&self, bots: &[String], filter: &Filter) -> Vec<Row> {
        let now = self.now();
        let state = self.host.state();
        let starts = item_starts(self);
        let registry = self.bots();
        let store = self.items();
        store
            .visible(now)
            .filter(|item| bots.contains(&item.bot) && filter.matches(item))
            .map(|item| Row {
                bot: item.bot.clone(),
                id: item.id.clone(),
                number: item.number,
                version: item.version,
                title: item.title.clone(),
                status: item.bot_status().to_owned(),
                active_workers: {
                    let item = board_item(&store, item);
                    let bot = registry.all().iter().find(|b| b.id == item.bot);
                    let reviews = active_reviews(&state, &item, bot, &store);
                    active_workers(&state, &item, &reviews, starts.get(&item.id).copied())
                },
                done_means: item.done_means.clone(),
                wait: item.wait.as_ref().map(|w| w.text.clone()),
                until: item.wait.as_ref().and_then(|w| w.until.clone()),
                after: item.after.clone(),
                ask: item.question.as_ref().map(|q| {
                    std::iter::once(q.text.as_str())
                        .chain(q.decisions.iter().map(|d| d.question.as_str()))
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n")
                }),
                description: filter.item.as_ref().and_then(|_| item.description.clone()),
            })
            .collect()
    }

    // Only the paired group owner may request this projection, and only for
    // members its shared roster locates here. Never accept a device in the payload.
    pub(in crate::agentctl::service::work) fn item_board_rows(
        &self,
        request: &Value,
        device: &str,
    ) -> R<Value> {
        let room = request["room"].as_str().unwrap_or_default();
        let actor = request["actor"].as_str().unwrap_or_default();
        let bots: Vec<String> = serde_json::from_value(request["bots"].clone())
            .map_err(|_| Fail::Tool(CHANGED.into()))?;
        if bots.is_empty()
            || bots.len() > MEMBERS_MAX
            || bots.iter().any(|id| self.bot_by_id(id).is_err())
        {
            return fail(CHANGED);
        }
        {
            let across = self.across();
            let Some(group) = across.copies.room(device, room) else {
                return fail(CHANGED);
            };
            if !members_of(group).any(|id| id == actor)
                || !bots.iter().all(|bot| {
                    members_of(group).any(|id| id == bot)
                        && across
                            .copies
                            .rooms_of(bot)
                            .any(|(host, _, shared)| host == device && shared["id"] == room)
                })
            {
                return fail(CHANGED);
            }
        }
        let filter = serde_json::from_value(request["filter"].clone())
            .map_err(|_| Fail::Tool(CHANGED.into()))?;
        Ok(json!(self.local_rows(&bots, &filter)))
    }

    // Match immutable ids only. A deleted member's name or a collision between
    // two computers must never select another bot's board.
    fn board_roster(&self, room: &str, actor: &str, from: Option<&str>) -> R<Vec<Owner>> {
        let ids = self
            .rooms()
            .all()
            .iter()
            .find(|r| r.id == room)
            .map(|r| r.members.clone())
            .ok_or_else(|| Fail::Tool(CHANGED.into()))?;
        let mut members = Vec::new();
        for bot in ids {
            let local = self.bot_by_id(&bot).ok();
            let across = self.across();
            let (name, device, availability) = {
                let mut hosts = across
                    .copies
                    .bot_rows()
                    .filter(|(_, _, row)| row["id"] == bot);
                let peer = hosts.next();
                if hosts.next().is_some() || (local.is_some() && peer.is_some()) {
                    return fail(CHANGED);
                }
                if let Some(record) = local {
                    (record.name, None, "available")
                } else if let Some((device, host, row)) = peer {
                    let name = row["name"]
                        .as_str()
                        .ok_or_else(|| Fail::Tool(CHANGED.into()))?;
                    (
                        name.to_owned(),
                        Some(device.to_owned()),
                        if host.online { "available" } else { "offline" },
                    )
                } else {
                    (bot.clone(), None, "unavailable")
                }
            };
            members.push(Owner {
                bot,
                name,
                device,
                availability: availability.into(),
            });
        }
        if !members
            .iter()
            .any(|m| m.bot == actor && m.device.as_deref() == from && m.availability == "available")
        {
            return fail(CHANGED);
        }
        Ok(members)
    }

    async fn read_board(
        &self,
        room: &str,
        actor: &str,
        from: Option<&str>,
        filter: &Filter,
    ) -> R<Board> {
        let mut members = self.board_roster(room, actor, from)?;
        let mut devices: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut local = Vec::new();
        for member in &members {
            if member.availability == "available" {
                match &member.device {
                    Some(device) => devices
                        .entry(device.clone())
                        .or_default()
                        .push(member.bot.clone()),
                    None => local.push(member.bot.clone()),
                }
            }
        }
        let mut items = if local.is_empty() {
            Vec::new()
        } else {
            self.local_rows(&local, filter)
        };
        let reads = devices.into_iter().map(|(device, bots)| async move {
            let request = json!({"action":"itemBoardRows", "room":room, "actor":actor, "bots":bots, "filter":filter});
            // A silent peer must not hold up the other boards until the CLI times out.
            let rows = tokio::time::timeout(
                Duration::from_millis(self.tuning.state_timeout_ms),
                self.host.bots_on(&device, &request),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|v| serde_json::from_value::<Vec<Row>>(v).ok())
            .filter(|rows| rows.iter().all(|row| bots.contains(&row.bot)));
            (device, rows)
        });
        let replies = join_all(reads).await;
        let current = self.board_roster(room, actor, from)?;
        if current
            .iter()
            .map(|m| (&m.bot, &m.device))
            .ne(members.iter().map(|m| (&m.bot, &m.device)))
        {
            return fail(CHANGED);
        }
        for (device, rows) in replies {
            if let Some(rows) = rows {
                items.extend(rows);
            } else {
                for member in members
                    .iter_mut()
                    .filter(|m| m.device.as_ref() == Some(&device))
                {
                    member.availability = "unavailable".into();
                }
            }
        }
        for (before, now) in members.iter_mut().zip(current) {
            if now.availability != "available" {
                before.availability = now.availability;
                items.retain(|row| row.bot != before.bot);
            }
        }
        Ok(Board {
            room: room.into(),
            members,
            items,
        })
    }

    pub(in crate::agentctl::service::work) async fn room_board_from(
        &self,
        request: &Value,
        device: &str,
    ) -> R<Value> {
        let room = request["room"].as_str().unwrap_or_default();
        let actor = request["actor"].as_str().unwrap_or_default();
        let filter = serde_json::from_value(request["filter"].clone())
            .map_err(|_| Fail::Tool(CHANGED.into()))?;
        Ok(json!(
            self.read_board(room, actor, Some(device), &filter).await?
        ))
    }

    pub(in crate::agentctl::service::work) async fn group_board(
        &self,
        caller: &ControlTab,
        args: &ItemArgs,
    ) -> R<String> {
        if args.scope.as_deref().is_some_and(|s| s != "group") {
            return fail("Use scope group or omit scope for your own board.");
        }
        let bot = self
            .bot_of_folder(&caller.cwd)
            .ok_or_else(|| Fail::Tool("momo_item works in a bot's chat".into()))?;
        let author = Member::local(&bot);
        self.room_author(caller, &author)?;
        let key = args.room.as_deref().map(str::trim);
        let (group, ids) = self.member_group(key, &bot.id)?;
        let item = if args.action == "show" {
            Some(
                args.item
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| {
                        Fail::Tool(
                            "show needs item (prefer the immutable id from group list).".into(),
                        )
                    })?
                    .to_owned(),
            )
        } else {
            None
        };
        let filter = Filter {
            item,
            status: args.status.clone(),
        };
        let board = if let Some(device) = group.device() {
            self.selection_online(&group)?;
            let request =
                json!({"action":"roomBoard","room":group.id,"actor":bot.id,"filter":filter});
            let reply = self
                .host
                .bots_on(device, &request)
                .await
                .map_err(|_| Fail::Tool(UNAVAILABLE.into()))?;
            let board: Board =
                serde_json::from_value(reply).map_err(|_| Fail::Tool(UNAVAILABLE.into()))?;
            if board.room != group.id
                || board.members.iter().map(|m| &m.bot).ne(ids.iter())
                || board.items.iter().any(|row| !ids.contains(&row.bot))
            {
                return fail(CHANGED);
            }
            board
        } else {
            self.read_board(&group.id, &bot.id, None, &filter).await?
        };
        self.room_author(caller, &author)?;
        if filter.item.is_some() {
            if board.items.is_empty() {
                return fail(
                    "No matching item on the available boards. Use group list to check member availability.",
                );
            }
            if board.items.len() > 1
                || (filter
                    .item
                    .as_deref()
                    .is_some_and(|key| key.trim_start_matches('#').parse::<u32>().is_ok())
                    && board.members.iter().any(|m| m.availability != "available"))
            {
                return fail(
                    "Cannot confirm a unique group item. Use the immutable item id from group list.",
                );
            }
        }
        let mut data = json!(board);
        data["scope"] = json!("group");
        data["count"] = json!(board.items.len());
        data["room_device"] = json!(group.device());
        let text = data.to_string();
        if ptc::active() {
            ptc::bounded(&data)?;
            ptc::emit(data, OpStatus::Succeeded);
        }
        Ok(text)
    }
}
