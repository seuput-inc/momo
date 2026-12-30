//! The authenticated computer link owns the caller and its request key. The
//! existing agent-control service owns every bot mutation and journal receipt.
mod homes;
mod mirror;
#[cfg(test)]
mod tests;
use super::*;
use crate::agentctl::service::{
    self, AgentControl,
    work::{item_request_key, items_feed},
};
use crate::remote::quota::{self, Which};
pub(crate) use homes::observe;
pub(crate) use mirror::{control_devices, notify};
use std::collections::{HashMap, HashSet};
use tokio::sync::watch;

#[derive(Default)]
pub(super) struct State {
    readers: Mutex<Readers>,
    hosts: Mutex<HashMap<String, mirror::Source>>,
    claims: Mutex<HashSet<(String, String)>>,
    roster_waits: Mutex<HashMap<String, RosterWait>>,
    pub(super) homes_changed: tokio::sync::Notify,
}

// Only the host can mark an already charged question as not yet accepted.
// Losing this in-memory proof leaves the durable quota receipt non-replayable.
struct RosterWait {
    input: String,
    since: std::time::Instant,
    waiting: bool,
}

#[derive(Default)]
struct Readers {
    local: bool,
    legacy: HashSet<u64>,
    feeds: HashSet<u64>,
    revision: u64,
}

impl Readers {
    fn publish(&self, control: &AgentControl) {
        control.items_legacy_audience(self.local, !self.legacy.is_empty());
    }
}

pub(super) async fn request(
    events: Events,
    peer: String,
    method: String,
    params: Value,
    wire: crate::remote::devices::routes::WireRequest,
) -> R<Value> {
    let svc = active()
        .filter(|s| s.events.same_output(&events))
        .ok_or_else(Fault::cancelled)?;
    let links = svc.links().ok_or_else(Fault::cancelled)?;
    let name = links.paired_name(&peer).ok_or_else(Fault::cancelled)?;
    let control = svc
        .control()
        .ok_or_else(|| Fault::new("error", "This computer's bots are not ready yet"))?;
    let invalid = || Fault::invalid_params(format!("Invalid {method} request"));
    match method.as_str() {
        "host.bots.home" => {
            let bot = params["name"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 200)
                .ok_or_else(invalid)?;
            if params.get("fromBot").is_some_and(|v| !v.is_boolean()) {
                return Err(invalid());
            }
            control
                .message_bot_home(bot, &peer, Some(&name), params["fromBot"] == true)
                .await
                .map_err(|e| service::fault_of(&e))
        }
        "host.bots.list" | "host.bots.unlist" => {
            let mut readers = svc.bots.readers.relock();
            if method == "host.bots.unlist" {
                readers.legacy.remove(&wire.link);
                readers.publish(&control);
                return Ok(Value::Null);
            }
            readers.legacy.insert(wire.link);
            readers.publish(&control);
            drop(readers);
            Ok(control.bots_share())
        }
        items_feed::PEER_QUERY => {
            let revision = svc.bots.readers.relock().revision;
            let result = control
                .items_answer_to(&params, &peer)
                .await
                .map_err(|e| service::fault_of(&e))?;
            if params["action"] == "itemsFeed" {
                let mut readers = svc.bots.readers.relock();
                if links.connected_links().contains(&wire.link) {
                    readers.feeds.insert(wire.link);
                }
                if readers.revision != revision {
                    links.announce_links(
                        |_, link| link == wire.link,
                        crate::remote::devices::notices::ITEMS_V2_CHANGED,
                        json!({"protocol":2}),
                    );
                }
            }
            Ok(result)
        }
        items_feed::PEER_CHANGE | "host.bots.command" => {
            let compact = method == items_feed::PEER_CHANGE;
            let request = if compact {
                params
            } else {
                params["request"].clone()
            };
            // What this computer's group members do right now goes to the link that shows the room, not to the device.
            if !compact && request["action"] == "roomWatch" {
                return crate::routines::room_feeds::watch_link(wire.link, &request)
                    .then(|| {
                        crate::routines::room_feeds::refresh(&control);
                        json!({})
                    })
                    .ok_or_else(invalid);
            }
            let access = !compact && request["action"] == "access";
            let mut answer =
                command(&control, &svc, &peer, &name, &wire.key, request, compact).await?;
            if access {
                // The devices paired with this computer, whom `reach` names.
                answer["peers"] = links.paired_peers();
            }
            Ok(answer)
        }
        _ => Err(invalid()),
    }
}

/// The folder of the bot `bot` of this computer, whose files the owner's pages show where the bot names them. For the
/// paired computer `device` only while the bot takes messages from it.
pub(crate) fn folder(bot: &str, device: Option<&str>) -> Option<String> {
    active()?.control()?.bot_folder(bot, device)
}

/// A second attempt can only reuse a charge when the recipient also dedupes
/// that same id. Returning false means this invocation must never refund it.
pub(crate) fn reserve(profile: &Path, device: &str, id: &str, replay_charged: bool) -> R<bool> {
    reserve_requests(profile, device, id, 1, replay_charged)
}

pub(super) fn reserve_requests(
    profile: &Path,
    device: &str,
    id: &str,
    requests: u64,
    replay_charged: bool,
) -> R<bool> {
    let result = quota::reserve(profile, Which::Peers, device, id, requests)?;
    if result["ok"] == true {
        return Ok(true);
    }
    if result["refusal"] == "duplicate" {
        if replay_charged && result["charged"] == true {
            return Ok(false);
        }
        return Err(Fault::new(
            "quota_duplicate",
            "This request was already reserved. Check its original result.",
        ));
    }
    let unit = if result["refusal"] == "requests" {
        "request"
    } else {
        "token"
    };
    Err(Fault::new(
        "remote_limit_reached",
        format!("This device's {unit} limit for today on this computer's models is used up."),
    ))
}

/// `botsReviewCharge {device, room, item, question}`: a bot of this computer leads the group `room` and is asked about a
/// question that `device`'s bot has for the owner. One request of that device's, once for one question.
pub(crate) fn charge_review(args: &Value) -> R<Value> {
    let svc = active().ok_or_else(Fault::cancelled)?;
    let device = args["device"].as_str().unwrap_or_default();
    let key = json!(["roomReview", args["room"], args["item"], args["question"]]);
    let id = format!("bot:{}", momo_base::sha256_hex(key.to_string().as_bytes()));
    match reserve(&svc.profile, device, &id, true) {
        Ok(_) => Ok(json!({})),
        Err(fault) if fault.code == "remote_limit_reached" => {
            Ok(json!({ "refused": fault.message }))
        }
        Err(fault) => Err(fault),
    }
}

/// The ledger's id for the work `request` starts, and whether the same id may come again. `asks`: how many of this
/// computer's bots a post in one of its groups asks.
fn reservation(request: &Value, wire: &str, asks: u64) -> Option<(String, bool)> {
    let logical_id = match request["action"].as_str()? {
        // The room posts one message id once, so a post sent again is the same charge. Other words or members with it
        // are another post.
        "roomPost" if asks > 0 => {
            let post = request["messageId"].as_str().filter(|id| !id.is_empty());
            post.map(|post| json!([post, request["text"], asks]).to_string())
        }
        "roomRetry" if asks > 0 => Some(json!([request["seq"], request["bot"]]).to_string()),
        "item" if request.get("answer").is_some() => item_request_key(request),
        "roomAsk" => request["mailId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        "create"
            if request["kickoff"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty()) =>
        {
            None
        }
        // Each starts a turn in the bot's home chat.
        "kickoff" | "handTo" => None,
        _ => return None,
    };
    Some(if let Some(id) = logical_id {
        let mut key = json!([request["action"], request["id"], id]);
        // A group's question refused with `fromStart` comes again under its mail id with the whole room. The ledger
        // never takes a refunded id again, so that one has a receipt of its own.
        if request["action"] == "roomAsk"
            && request["whole"] == true
            && let Some(key) = key.as_array_mut()
        {
            key.push(json!("whole"));
        }
        let hash = momo_base::sha256_hex(key.to_string().as_bytes());
        let again = matches!(
            request["action"].as_str(),
            Some("item" | "roomPost" | "roomRetry")
        );
        (format!("bot:{hash}"), again)
    } else {
        (wire.to_owned(), false)
    })
}

async fn command(
    control: &AgentControl,
    svc: &Services,
    peer: &str,
    name: &str,
    wire: &str,
    request: Value,
    compact: bool,
) -> R<Value> {
    if !request["action"]
        .as_str()
        .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= 64)
    {
        return Err(Fault::invalid_params("Invalid bot action"));
    }
    if compact {
        items_feed::validate_change(&request).map_err(|e| service::fault_of(&e))?;
    }
    // The receipt belongs to the host's authenticated wire request, never
    // to any key the client put in the bot command.
    let create_key = (!compact && request["action"] == "create")
        .then(|| momo_base::sha256_hex(json!([peer, wire]).to_string().as_bytes()));
    let asks = if !compact && matches!(request["action"].as_str(), Some("roomPost" | "roomRetry")) {
        // Refused before it is charged.
        control
            .room_asks_here(&request, peer, name)
            .map_err(|e| service::fault_of(&e))?
    } else {
        1
    };
    let charge = reservation(&request, wire, asks);
    let profile = &svc.profile;
    let mut refund = None;
    let mut question = None;
    let mut retry = false;
    if !compact && request["action"] == "roomAsk" && request["mailId"].is_string() {
        let key = momo_base::sha256_hex(json!([peer, request["mailId"]]).to_string().as_bytes());
        let mut waits = svc.bots.roster_waits.relock();
        // Same recovery window as RoomTurn::recent. Never extend it on a retry.
        waits.retain(|_, entry| entry.since.elapsed().as_secs() < 3600);
        if request.get("groupFolders").is_some() || waits.contains_key(&key) {
            let input = momo_base::sha256_hex(request.to_string().as_bytes());
            if let Some(entry) = waits.get_mut(&key) {
                if entry.input != input {
                    return Err(Fault::invalid_params("The pending group question changed"));
                }
                // Consume before dispatch. A concurrent or accepted duplicate must
                // probe roomAskState via the normal quota_duplicate response.
                retry = std::mem::take(&mut entry.waiting);
            }
            question = Some((key, input));
        }
    }
    if let Some((id, replay)) = &charge
        && (reserve_requests(profile, peer, id, asks, *replay || retry)? || retry)
    {
        refund = Some(id);
    }
    let mut result = if compact {
        control.items_change_from(&request).await
    } else {
        control
            .bots_from(request, peer, name, create_key.as_deref())
            .await
    }
    .map_err(|e| service::fault_of(&e));
    if let Some((key, input)) = question {
        if result
            .as_ref()
            .is_err_and(|e| e.code == "room_wait_for_roster")
        {
            let mut waits = svc.bots.roster_waits.relock();
            if retry {
                if let Some(entry) = waits.get_mut(&key)
                    && entry.input == input
                {
                    entry.waiting = true;
                }
            } else {
                waits.entry(key).or_insert_with(|| RosterWait {
                    input,
                    since: std::time::Instant::now(),
                    waiting: true,
                });
            }
        } else if retry && result.as_ref().is_ok_and(|r| r["fromStart"] == true) {
            // The existing whole-room fallback uses its own reservation.
            svc.bots.roster_waits.relock().remove(&key);
        }
    }
    let refused = result
        .as_ref()
        .is_ok_and(|reply| reply.get("refused").is_some());
    // Once dispatched, a failure may be a lost reply. Only a verified negative
    // receipt proves a failed create never started the requested work.
    let absent = (result.is_err() || refused)
        && create_key
            .as_ref()
            .is_some_and(|key| matches!(control.bots().peer_created(peer, key), Ok(false)));
    if absent && let Err(error) = &mut result {
        error.message.insert_str(0, "[bot_create_refused] ");
    }
    let idle = result
        .as_ref()
        .is_ok_and(|reply| reply["kickoffSent"] == false);
    if (absent || idle || (refused && create_key.is_none()))
        && let Some(id) = refund
    {
        quota::refund(profile, Which::Peers, peer, id)?;
    }
    result
}
