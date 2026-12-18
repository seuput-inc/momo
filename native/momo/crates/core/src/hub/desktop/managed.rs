//! The owner's dispatch is durable in AgentControl. A tool lease only lives on
//! the connection that asked for it and is discarded when that link closes.
use super::*;
use crate::agentctl::service::AgentControl;
use crate::remote::{
    self,
    devices::{self, tab::is_item_tab},
};
use std::{collections::HashMap, time::Duration};
use tokio::sync::oneshot;

const CHECK_TIMEOUT: Duration = Duration::from_millis(1250);

struct Challenge {
    link: u64,
    session: String,
    mail: Option<String>,
    answer: oneshot::Sender<bool>,
}

#[derive(Default)]
pub(super) struct Challenges {
    waiting: Mutex<HashMap<String, Challenge>>,
}

struct Pending<'a>(&'a Challenges, String);
impl Drop for Pending<'_> {
    fn drop(&mut self) {
        self.0.waiting.relock().remove(&self.1);
    }
}

impl Challenges {
    pub(super) fn disconnected(&self, link: u64) {
        self.waiting.relock().retain(|_, c| c.link != link);
    }

    fn verdict(&self, link: u64, params: &Value) -> R<Value> {
        let invalid = || Fault::invalid_params("Invalid item verdict");
        let request = params["request"].as_str().ok_or_else(invalid)?;
        let allowed = params["allowed"].as_bool().ok_or_else(invalid)?;
        let mail = match params.get("mailKey") {
            Some(Value::Null) => None,
            Some(Value::String(key)) => Some(key.as_str()),
            _ => return Err(invalid()),
        };
        let mut waiting = self.waiting.relock();
        if waiting.get(request).is_none_or(|c| c.link != link) {
            return Err(denied());
        }
        if let Some(check) = waiting.remove(request) {
            if crate::sessions::deleted::has_of(&check.session, None, None)
                || crate::sessions::deleted::mutating(&check.session, None)
            {
                return Err(denied());
            }
            let _ = check.answer.send(allowed && mail == check.mail.as_deref());
        }
        Ok(Value::Null)
    }
}

fn denied() -> Fault {
    Fault::new(
        "remote_blocked",
        "This connection cannot run managed items.",
    )
}

impl Services {
    fn item_peer(&self, peer: &str, link: u64) -> R<AgentControl> {
        if !remote::has_link(link) {
            return Err(Fault::new("remote_offline", "The peer connection ended."));
        }
        if !self
            .links()
            .is_some_and(|links| links.allows_item_peer(peer, link))
        {
            return Err(denied());
        }
        self.control()
            .filter(|control| control.host.state().enabled)
            .ok_or_else(denied)
    }

    async fn agent_control(&self, method: &str, args: Value) -> R<Value> {
        let port = self.control().ok_or_else(denied)?.host.port().id();
        self.call(
            "agentControl.call",
            json!({"port":port,"method":method,"args":args}),
        )
        .await
    }

    async fn receipt(&self, peer: &str, tab: &str, step: Value) -> R<Value> {
        self.agent_control(
            "peerItemReceipt",
            json!({"peer":peer,"tab":tab,"step":step}),
        )
        .await
    }

    async fn item_tree(
        &self,
        peer: &str,
        link: u64,
        params: &Value,
        create: impl AsyncFnOnce(&Value) -> R<Value>,
    ) -> R<Value> {
        let invalid = || Fault::invalid_params("Invalid managed worktree request");
        let tab = params["itemTab"]
            .as_str()
            .filter(|t| is_item_tab(t))
            .ok_or_else(invalid)?;
        if let Some(discard) = params.get("discard") {
            if discard != true && !discard.is_object() {
                return Err(invalid());
            }
            // Never let an owner choose a path to remove. The journal names
            // the checkout. The pool verifies the tab is closed first.
            let tree = crate::pool::peer::abort_item(peer, link, tab).await?;
            return if tree.is_null() {
                Ok(json!(true))
            } else {
                let removed = crate::pool::discard_item_tree(tree).await?;
                if matches!(removed.as_str(), Some("removed" | "branch-kept")) {
                    self.receipt(peer, tab, json!({"op":"discarded"})).await?;
                }
                Ok(removed)
            };
        }
        let base = params["baseCwd"]
            .as_str()
            .filter(|p| Path::new(p).is_absolute())
            .ok_or_else(invalid)?;
        let name = params["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .ok_or_else(invalid)?;
        let prefix = params["branchPrefix"].as_str().ok_or_else(invalid)?;
        let reference = &params["baseRef"];
        if !reference.is_null() && !reference.is_string() {
            return Err(invalid());
        }
        let bytes = json!([base, name, reference, prefix]).to_string();
        let fingerprint = crate::sha256_hex(bytes.as_bytes());
        let prior = item_receipt(
            peer,
            link,
            tab,
            json!({"op":"worktree","fingerprint":fingerprint}),
        )
        .await?;
        if prior.is_object() {
            return Ok(prior);
        }
        if prior != true {
            return Err(denied());
        }
        let input = json!({"baseCwd":base,"name":name,"baseRef":reference,"branchPrefix":prefix});
        let made = match create(&input).await {
            Ok(tree) => tree,
            Err(error) => {
                let _ = self.receipt(peer, tab, json!({"op":"abort"})).await;
                return Err(error);
            }
        };
        // Save even after a disconnect. A retry recovers the same checkout.
        if let Err(error) = self
            .receipt(
                peer,
                tab,
                json!({"op":"treeCreated","fingerprint":fingerprint,"tree":made}),
            )
            .await
        {
            let _ = crate::pool::discard_item_tree(made).await;
            return Err(error);
        }
        Ok(made)
    }

    pub(super) async fn managed(
        &self,
        peer: &str,
        link: u64,
        method: &str,
        params: Value,
    ) -> R<Value> {
        self.item_peer(peer, link)?;
        let answer = match method {
            "host.item.verdict" => self.challenges.verdict(link, &params)?,
            "host.item.worktree" => {
                self.item_tree(peer, link, &params, crate::pool::create_agent)
                    .await?
            }
            "host.item.artifact" => self.artifact(method, peer, params, link).await?,
            "host.item.fence" | "host.item.backend" | "host.item.accept" => {
                let ready = item_receipt(peer, link, "capability", json!({"op":"ready"})).await?;
                if ready != 1 {
                    return Err(Fault::new("unsupported", "No managed worker fence."));
                }
                if method == "host.item.fence" {
                    return Ok(ready);
                }
                let backend = || {
                    crate::pool::paired_worker_backend(
                        &crate::accounts::registry_for_dir(&self.profile),
                        &params,
                    )
                };
                if method == "host.item.backend" {
                    backend()?
                } else {
                    let pinned: crate::agent::BackendId =
                        serde_json::from_value(params["backend"].clone())
                            .map_err(Fault::invalid_params)?;
                    if backend()? != json!(pinned) {
                        return Ok(json!({"backendChanged":true}));
                    }
                    if !pinned.supports(crate::agent::HarnessCapability::ManagedItems) {
                        return Err(Fault::new(
                            "unsupported",
                            "This runtime cannot fence a managed worker.",
                        ));
                    }
                    let effect = &params["effect"];
                    let key = effect["effectKey"].as_str().ok_or_else(denied)?;
                    let tab = format!("item-{key}");
                    if !is_item_tab(&tab) {
                        return Err(denied());
                    }
                    item_receipt(
                        peer,
                        link,
                        &tab,
                        json!({"op":"accept","effect":effect,"backend":pinned}),
                    )
                    .await?
                }
            }
            _ => {
                return Err(Fault::new(
                    "unsupported",
                    "Unknown managed worker operation.",
                ));
            }
        };
        self.item_peer(peer, link)?;
        Ok(answer)
    }

    pub(super) fn item_notice(self: &Arc<Self>, pending: &mut JoinSet<()>, data: &Value) {
        let Some(client) = data["client"].as_u64().and_then(devices::client_of) else {
            return;
        };
        let Some(link) = data["link"].as_u64() else {
            return;
        };
        let Some(links) = self.links().filter(|l| client.item_owner_on(l, link)) else {
            return;
        };
        let svc = self.clone();
        let challenge = data["data"].clone();
        pending.spawn(async move {
            let args = json!({
                "device":client.device_id, "tab":challenge["tab"], "check":challenge["check"]
            });
            let answer = svc
                .agent_control("ownerGrantsPeerItem", args)
                .await
                .unwrap_or_default();
            let verdict = json!({
                "request":challenge["request"], "allowed":answer["allowed"]==true,
                "mailKey":answer["mailKey"]
            });
            client.item_verdict(&links, link, verdict).await;
        });
    }
}

pub(crate) fn require_item_peer(peer: &str, link: u64) -> R<AgentControl> {
    active().ok_or_else(denied)?.item_peer(peer, link)
}

pub(crate) async fn item_receipt(peer: &str, link: u64, tab: &str, step: Value) -> R<Value> {
    let svc = active().ok_or_else(denied)?;
    svc.item_peer(peer, link)?;
    let result = svc.receipt(peer, tab, step).await?;
    svc.item_peer(peer, link)?;
    Ok(result)
}

pub(crate) async fn check_peer_item(peer: &str, tab: &str, pid: u32, check: &Value) -> bool {
    // A stalled lane or a slow receipt read must not extend an owner's lease.
    let until = tokio::time::Instant::now() + CHECK_TIMEOUT;
    tokio::time::timeout_at(until, challenge_owner(peer, tab, pid, check))
        .await
        .unwrap_or(false)
        && tokio::time::Instant::now() < until
}

async fn challenge_owner(peer: &str, tab: &str, pid: u32, check: &Value) -> bool {
    let Some(session) = check["session"].as_str() else {
        return false;
    };
    let Some(svc) = active() else { return false };
    let Some(links) = svc.links() else {
        return false;
    };
    let runner = || crate::pool::peer::item_link(peer, tab, pid, session);
    let Some(link) = runner().await else {
        return false;
    };
    let Ok(row) = item_receipt(peer, link, tab, json!({"op":"read"})).await else {
        return false;
    };
    if row["item"] != check["item"]
        || row["generation"] != check["generation"]
        || !row["session"].is_null() && row["session"] != session
    {
        return false;
    }
    let request = crate::web::uploads::uuid();
    let (answer, rx) = oneshot::channel();
    let _pending = Pending(&svc.challenges, request.clone());
    svc.challenges.waiting.relock().insert(
        request.clone(),
        Challenge {
            link,
            session: session.into(),
            mail: check["mail"]["key"].as_str().map(str::to_owned),
            answer,
        },
    );
    links.send_item_check(
        peer,
        link,
        &json!({"request":request,"tab":tab,"check":check}),
    ) && matches!(rx.await, Ok(true))
        && runner().await == Some(link)
        && svc.item_peer(peer, link).is_ok()
}

#[cfg(test)]
pub(super) mod tests;
