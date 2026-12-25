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
    pub(super) homes_changed: tokio::sync::Notify,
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
                .bot_home(bot, &peer, Some(&name), params["fromBot"] == true)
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
                .items_answer_from(&params)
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
            let access = !compact && request["action"] == "access";
            let mut answer = command(
                &control,
                &svc.profile,
                &peer,
                &name,
                &wire.key,
                request,
                compact,
            )
            .await?;
            if access {
                // The devices paired with this computer, whom `reach` names.
                answer["peers"] = links.paired_peers();
            }
            Ok(answer)
        }
        _ => Err(invalid()),
    }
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

fn reservation(request: &Value, wire: &str) -> Option<(String, bool)> {
    let logical_id = match request["action"].as_str()? {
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
        let hash = momo_base::sha256_hex(
            json!([request["action"], request["id"], id])
                .to_string()
                .as_bytes(),
        );
        (format!("bot:{hash}"), request["action"] == "item")
    } else {
        (wire.to_owned(), false)
    })
}

async fn command(
    control: &AgentControl,
    profile: &Path,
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
    let charge = reservation(&request, wire);
    let mut refund = None;
    if let Some((id, replay)) = &charge
        && reserve(profile, peer, id, *replay)?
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
