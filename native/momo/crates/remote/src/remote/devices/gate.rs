//! Who may use this computer, per connection (was `RemoteDevices.#gate` and `#admit` in `src/main/remote/devices.ts`
//! and `RemoteHost.#bindDevice` in `host-server.ts`). The gate: a tailnet address (loopback too in a test build),
//! a node `tailscale whois` names with a login, that login on Mobile web's allowed list (this computer's own login
//! when the list is unset), and its node not blocked. The record: a
//! node holds one device and one key (TOFU), a code-paired record binds to the first node it connects from with its
//! old key, and a new device is recorded only once the person approved it when they asked to be asked (`admit`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::super::tailnet;
use super::{Devices, instance, text};
use crate::clock;
use crate::fs::order::js_trim;
use crate::web;
use crate::web::deps::{PairingDetails, PairingOutcome};
use crate::web::devices::Blocks;
use momo_base::relock::Relock;

/// Owner-issued rights for one repository and one pairing. No permission
/// implies any other. Connecting, disconnecting and delegating stay local.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct HomeRepoGrant {
    pub read: bool,
    pub manage: bool,
    pub save: bool,
}

impl HomeRepoGrant {
    pub(crate) fn permits(&self, channel: &str, op: Option<&str>) -> bool {
        match (channel, op) {
            (
                "home-repo:read",
                Some(
                    "status" | "tree" | "search" | "document" | "section" | "outline" | "links"
                    | "graph" | "history" | "diff" | "conflicts" | "inbox" | "learning" | "health",
                ),
            ) => self.read,
            ("home-repo:manage", Some("sync" | "reindex" | "runCurator")) => self.manage,
            ("home-repo:manage", Some("revert" | "runRefactor")) => self.manage && self.save,
            ("home-repo:save", None) => self.save,
            _ => false,
        }
    }
}

#[derive(PartialEq)]
pub(super) struct ItemPin {
    key: String,
    node: String,
    login: String,
    paired_at: u64,
}

impl ItemPin {
    pub(super) fn read(row: &Map<String, Value>) -> Option<Self> {
        let field = |key| text(row, key).filter(|s| !s.is_empty());
        Some(Self {
            key: field("staticPub")?,
            node: field("nodeId")?,
            login: field("login")?,
            paired_at: row.get("pairedAt")?.as_u64()?,
        })
    }
}

/// The visitor's facts for the record and the approval question, or the refusal code.
pub async fn gate(devices: u64, ip: &str) -> Result<(Value, String), String> {
    let Some(devices) = instance(devices) else {
        return Err("protocol".into());
    };
    let visitor = devices.gate(ip).await?;
    Ok((visitor, devices.name()))
}

/// The device record this connection is pinned to: its key and this computer's name, or the refusal code.
pub async fn bind(
    devices: u64,
    link: u64,
    init: &Value,
    visitor: &Value,
) -> Result<(String, String), String> {
    let Some(devices) = instance(devices) else {
        return Err("protocol".into());
    };
    let mut bound = match devices.bind(init, visitor).await {
        Ok(bound) => bound,
        Err(code) => {
            devices.refused(link, &code, visitor.get("ip").and_then(Value::as_str));
            return Err(code);
        }
    };
    let static_pub = text(&bound, "staticPub").unwrap_or_default();
    if let Some(arriving) = devices.inner().host.arriving.get_mut(&link) {
        // A known node can have changed logins. Keep the actual visitor on
        // the connection so a stored login cannot grant the new visitor a lease.
        bound.insert("login".into(), visitor["login"].clone());
        arriving.1 = Some(bound);
    }
    Ok((static_pub, devices.name()))
}

/// A refusal at the gate, for the runtime log; the connection is no longer arriving.
pub fn refused_at_gate(devices: u64, link: u64, code: &str, ip: &str) {
    if let Some(devices) = instance(devices) {
        devices.refused(link, code, Some(ip));
    }
}

impl Devices {
    fn refused(&self, link: u64, code: &str, ip: Option<&str>) {
        self.inner().host.arriving.remove(&link);
        self.log(
            "refused",
            json!({"code": code, "ip": ip.unwrap_or_default()}),
        );
    }

    async fn gate(&self, ip: &str) -> Result<Value, String> {
        let loopback = self.inner().loopback && (ip == "127.0.0.1" || ip == "::1");
        if !tailnet::is_tailnet_address(ip) && !loopback {
            return Err("not_tailnet".into());
        }
        let peer = self.whois(ip).await;
        let field = |key: &str| {
            peer.as_ref()
                .and_then(|peer| peer.get(key))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let (Some(node_id), Some(login)) = (field("nodeId"), field("login")) else {
            return Err("no_identity".into());
        };
        // No answer, or one that is not a list and a verdict, is a gate that failed (`protocol`, as a gate that
        // threw in main was), never an unset list or an unblocked node.
        let Some((listed, blocked)) = self.policy(&json!(node_id), &login).await else {
            return Err("protocol".into());
        };
        // Unset list: this computer's own account, as Mobile web reads it (its poll may not have stored it yet).
        let users = if listed.is_empty() {
            vec![
                self.status()
                    .await
                    .and_then(|status| {
                        status
                            .get("login")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default(),
            ]
        } else {
            listed
        };
        if !allowed_login(&users, &login) {
            return Err("not_allowed".into());
        }
        if blocked {
            return Err("blocked".into());
        }
        Ok(json!({
            "nodeId": node_id,
            "login": login,
            "nodeName": peer.as_ref().and_then(|peer| peer.get("nodeName")).cloned().unwrap_or(Value::Null),
            "ip": ip,
        }))
    }

    fn native_policy(&self, node_id: &Value, login: &str) -> Option<(Vec<String>, bool)> {
        web::owner_host(&self.user_data, &self.events)?;
        let (users, _) = crate::tailscale::mobile_policy(&self.user_data, &self.events)?;
        let blocked = web::store::stores(&self.user_data)
            .blocks
            .check(node_id.as_str(), Some(login));
        Some((users, blocked.is_some()))
    }

    /// Recheck the handshake identity and the current sharing policy at
    /// each managed operation. A new hello supersedes the previous link.
    pub fn allows_item_peer(&self, peer: &str, link: u64) -> bool {
        self.allows_pinned_peer(peer, link)
    }

    fn allows_pinned_peer(&self, peer: &str, link: u64) -> bool {
        let Some(record) = self.peers.relock().get(peer) else {
            return false;
        };
        let Some(pin) = ItemPin::read(&record) else {
            return false;
        };
        {
            let inner = self.inner();
            if inner.disposed
                || !inner.host_enabled
                || !inner.host.running
                || !inner
                    .host
                    .links
                    .iter()
                    .rev()
                    .find(|l| l.device == peer)
                    .is_some_and(|l| l.id == link && l.item_pin.as_ref() == Some(&pin))
            {
                return false;
            }
        }
        let allowed =
            |(users, blocked): (Vec<String>, bool)| !blocked && allowed_login(&users, &pin.login);
        #[cfg(any(test, feature = "test-support"))]
        if let Some(policy) = self.item_policy.relock().clone() {
            return allowed(policy);
        }
        self.native_access
            && self
                .native_policy(&record["nodeId"], &pin.login)
                .is_some_and(allowed)
    }

    /// Internal grant lookup key. Re-pairing with the same device id must
    /// never pick up rights from an earlier pairing or another host.
    pub fn home_repo_peer_key(&self, peer: &str) -> Option<String> {
        let record = self.peers.relock().get(peer)?;
        let pin = ItemPin::read(&record)?;
        let bytes = serde_json::to_vec(&(
            &self.identity.device_id,
            peer,
            pin.key,
            pin.node,
            pin.login,
            pin.paired_at,
        ))
        .ok()?;
        Some(crate::sha256_hex(&bytes))
    }

    /// Only a pinned, currently allowed peer may act on the active local
    /// binding. A wrapped request cannot target another device or binding.
    pub fn allows_home_repo_peer(
        &self,
        peer: &str,
        link: u64,
        method: &str,
        params: &Value,
        active_binding: &str,
        grant: &HomeRepoGrant,
    ) -> bool {
        let channel = match method {
            "host.homeRepo.read" => "home-repo:read",
            "host.homeRepo.manage" => "home-repo:manage",
            "host.homeRepo.save" => "home-repo:save",
            _ => return false,
        };
        let Some(request) = params.get("request").and_then(Value::as_object) else {
            return false;
        };
        let op = match request.get("op") {
            None => None,
            Some(Value::String(op)) => Some(op.as_str()),
            _ => return false,
        };
        // Votes use the pinned computer link only. A paired web page has
        // no ballot operation, even with host administration permission.
        let ballot = channel == "home-repo:manage"
            && op == Some("curator")
            && grant.manage
            && grant.read
            && request.len() == 2
            && request.get("message").is_some_and(Value::is_object);
        (ballot || grant.permits(channel, op))
            && params.as_object().is_some_and(|p| p.len() == 3)
            && params["ownerDevice"].as_str() == Some(self.identity.device_id.as_str())
            && !active_binding.trim().is_empty()
            && params["binding"].as_str() == Some(active_binding)
            && !request.contains_key("ownerDevice")
            && !request.contains_key("binding")
            && self.allows_home_link(peer, link)
    }

    pub(super) fn allows_home_link(&self, peer: &str, link: u64) -> bool {
        self.allows_pinned_peer(peer, link) && super::super::has_link(link)
    }

    /// For outbound calls and incoming changes, a remembered host is usable
    /// only while its current authenticated connection still holds the pin.
    pub fn home_repo_link(&self, device: &str) -> Option<u64> {
        let client = {
            let inner = self.inner();
            if inner.disposed {
                return None;
            }
            inner.clients.get(device)?.clone()
        };
        let link = client.current_link()?;
        client.item_owner_on(self, link).then_some(link)
    }

    /// Core supplies the subscriber's current grant, fetched for the active
    /// binding and pairing just before delivery.
    pub fn send_home_repo_change(
        &self,
        peer: &str,
        link: u64,
        active_binding: &str,
        grant: &HomeRepoGrant,
        event: &Value,
    ) -> bool {
        grant.read
            && event.get("binding").and_then(Value::as_str) == Some(active_binding)
            && self.send_pinned_notice(peer, link, super::notices::HOME_REPO_EVENT, event)
    }

    pub fn send_item_check(&self, peer: &str, link: u64, data: &Value) -> bool {
        self.send_pinned_notice(peer, link, super::notices::ITEM_CHECK_EVENT, data)
    }

    pub(super) fn send_pinned_notice(
        &self,
        peer: &str,
        link: u64,
        event: &str,
        data: &Value,
    ) -> bool {
        let Some((_, checked)) = super::notices::notice(event, data) else {
            return false;
        };
        self.allows_pinned_peer(peer, link)
            && super::super::send_on_link(
                link,
                json!({"t":"evt","event":event,"data":checked})
                    .to_string()
                    .into_bytes(),
            )
    }

    /// The same live policy and block book for the handshake and every device-order exchange.
    /// A missing service is a refusal. Only a rig with an injected gate asks main.
    pub(super) async fn policy(&self, node_id: &Value, login: &str) -> Option<(Vec<String>, bool)> {
        if self.native_access {
            return self.native_policy(node_id, login);
        }
        let policy = super::super::ask(
            &self.events,
            "policy",
            json!({"devices": self.id, "nodeId": node_id, "login": login}),
        )
        .await?;
        let users = policy.get("allowedUsers")?.as_array()?;
        let blocked = policy.get("blocked")?.as_bool()?;
        let listed = users
            .iter()
            .filter_map(|user| user.as_str().map(str::to_owned))
            .collect();
        Some((listed, blocked))
    }

    async fn admit(&self, visitor: &Value, name: &str) -> bool {
        if !self.native_access {
            return super::super::ask(
                &self.events,
                "admit",
                json!({"devices": self.id, "visitor": visitor, "name": name}),
            )
            .await
                == Some(Value::Bool(true));
        }
        let Some(host) = web::owner_host(&self.user_data, &self.events) else {
            return false;
        };
        match crate::tailscale::mobile_policy(&self.user_data, &self.events) {
            None => false,
            Some((_, false)) => true,
            Some((_, true)) => {
                let field = |key: &str| visitor[key].as_str().unwrap_or_default().to_owned();
                let details = PairingDetails {
                    name: name.to_owned(),
                    user_agent: field("nodeName"),
                    tailscale_login: field("login"),
                    ip: field("ip"),
                };
                matches!(
                    web::pairing::confirm(host, details, true, None).await,
                    PairingOutcome::Approved { .. }
                )
            }
        }
    }

    /// Pinned per node: a node already holding another device or key is refused until that record is removed, so
    /// nobody gets a fresh record (and quota) by changing keys.
    async fn bind(&self, init: &Value, visitor: &Value) -> Result<Map<String, Value>, String> {
        let get = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let (device, name, static_pub) = (
            get(init, "deviceId"),
            get(init, "name"),
            get(init, "staticPub"),
        );
        let (node, login) = (get(visitor, "nodeId"), get(visitor, "login"));
        let conflict = |devices: &Devices| {
            devices.peers.relock().by_node(&node).is_some_and(|held| {
                text(&held, "deviceId").as_deref() != Some(device.as_str())
                    || text(&held, "staticPub").as_deref() != Some(static_pub.as_str())
            })
        };
        if conflict(self) {
            return Err("key_mismatch".into());
        }
        let known = self.peers.relock().get(&device);
        if let Some(known) = known {
            if text(&known, "staticPub").as_deref() != Some(static_pub.as_str()) {
                return Err("key_mismatch".into());
            }
            match text(&known, "nodeId") {
                Some(held) if held != node => return Err("key_mismatch".into()),
                Some(_) => return Ok(known),
                None => {
                    let bound = self
                        .peers
                        .relock()
                        .update(
                            &device,
                            vec![
                                ("nodeId".into(), Some(Value::from(node.clone()))),
                                ("login".into(), Some(Value::from(login.clone()))),
                            ],
                        )
                        .map_err(|_| "protocol".to_owned())?;
                    self.tell();
                    return Ok(bound.unwrap_or(known));
                }
            }
        }
        if !self.admit(visitor, &name).await {
            return Err("declined".into());
        }
        // Another connection of this node may have been recorded while the person was asked.
        if conflict(self) || self.peers.relock().get(&device).is_some() {
            return Err("key_mismatch".into());
        }
        let mut peer = Map::new();
        peer.insert("deviceId".into(), device.into());
        peer.insert("name".into(), name.into());
        peer.insert("staticPub".into(), static_pub.into());
        peer.insert("nodeId".into(), node.into());
        peer.insert("login".into(), login.into());
        peer.insert("pairedAt".into(), clock::now_ms().into());
        self.peers
            .relock()
            .put(peer.clone())
            .map_err(|_| "protocol".to_owned())?;
        self.tell();
        Ok(peer)
    }
}

/// `login` is on `allowed`, case and surrounding space aside (`allowedLogin`, mobile-web.ts).
pub(super) fn allowed_login(allowed: &[String], login: &str) -> bool {
    let lower = |text: &str| js_trim(text).to_lowercase();
    let wanted = lower(login);
    !wanted.is_empty() && allowed.iter().any(|user| lower(user) == wanted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::devices::routes::Loopback;
    use crate::server::Events;

    #[test]
    fn home_repo_rights_are_independent_and_unknown_ops_are_denied() {
        let read = "home-repo:read";
        let manage = "home-repo:manage";
        let save = "home-repo:save";
        for mask in 0..8 {
            let grant = HomeRepoGrant {
                read: mask & 1 != 0,
                manage: mask & 2 != 0,
                save: mask & 4 != 0,
            };
            assert_eq!(grant.permits(read, Some("search")), grant.read);
            assert_eq!(grant.permits(read, Some("health")), grant.read);
            assert!(!grant.permits(manage, Some("health")));
            assert!(!grant.permits(read, Some("runRefactor")));
            assert_eq!(grant.permits(manage, Some("sync")), grant.manage);
            for op in ["revert", "runRefactor"] {
                assert_eq!(grant.permits(manage, Some(op)), grant.manage && grant.save);
            }
            assert_eq!(grant.permits(save, None), grant.save);
            for op in [
                "curator",
                "connect",
                "create",
                "organize",
                "disconnect",
                "grant",
                "repositories",
                "unknown",
            ] {
                assert!(!grant.permits(manage, Some(op)));
                assert!(!grant.permits(read, Some(op)));
                assert!(!grant.permits(save, Some(op)));
            }
        }
    }

    #[tokio::test]
    async fn home_repo_gate_pins_the_pairing_link_owner_and_binding() {
        let profile = tempfile::tempdir().unwrap();
        let (events, _keep, _frames) = Events::capture();
        let mut wire = Loopback::open(profile.path(), events, |_, _, _, _, _, _| {
            Box::pin(async { unreachable!() })
        })
        .await;
        let devices = instance(wire.id).unwrap();
        let peer = wire.peer.clone();
        let key = devices.home_repo_peer_key(&peer).unwrap();
        let grant = HomeRepoGrant {
            read: true,
            manage: true,
            save: true,
        };
        let read = "host.homeRepo.read";
        let request = json!({"ownerDevice":wire.host,"binding":"one","request":{"op":"tree"}});
        let allowed = |link, method: &str, params: &Value| {
            devices.allows_home_repo_peer(&peer, link, method, params, "one", &grant)
        };
        assert!(allowed(wire.link, read, &request));
        assert!(!devices.allows_home_repo_peer(
            &peer,
            wire.link,
            read,
            &request,
            "one",
            &HomeRepoGrant::default()
        ));
        assert!(!devices.allows_home_repo_peer("other", wire.link, read, &request, "one", &grant));
        assert!(!devices.allows_home_repo_peer(&peer, wire.link, read, &request, "two", &grant));
        assert!(!allowed(wire.link, "host.homeRepo.unknown", &request));
        for field in ["ownerDevice", "binding", "peer"] {
            let mut modified = request.clone();
            modified[field] = json!("other");
            assert!(!allowed(wire.link, read, &modified));
        }
        for field in ["ownerDevice", "binding"] {
            let mut modified = request.clone();
            modified["request"][field] = json!("other");
            assert!(!allowed(wire.link, read, &modified));
        }
        let mut modified = request.clone();
        modified["request"] = json!({"op":null});
        assert!(!allowed(wire.link, "host.homeRepo.save", &modified));
        modified["request"] = json!({"path":"index.md","markdown":"hello","expectedBlob":null});
        assert!(allowed(wire.link, "host.homeRepo.save", &modified));
        modified["request"] = json!({"op":"revert"});
        assert!(allowed(wire.link, "host.homeRepo.manage", &modified));
        for op in ["connect", "create", "organize", "disconnect"] {
            modified["request"] = json!({"op":op,"repository":"sample/home"});
            assert!(!grant.permits("home-repo:manage", Some(op)));
            assert!(!allowed(wire.link, "host.homeRepo.manage", &modified));
        }

        let ballot = json!({"ownerDevice":wire.host, "binding":"one",
            "request":{"op":"curator","message":{"action":"inspect"}}});
        for mask in 0..8 {
            let rights = HomeRepoGrant {
                read: mask & 1 != 0,
                manage: mask & 2 != 0,
                save: mask & 4 != 0,
            };
            assert_eq!(
                devices.allows_home_repo_peer(
                    &peer,
                    wire.link,
                    "host.homeRepo.manage",
                    &ballot,
                    "one",
                    &rights
                ),
                rights.read && rights.manage
            );
        }
        let mut forged = ballot.clone();
        forged["request"]["device"] = json!("another");
        assert!(!allowed(wire.link, "host.homeRepo.manage", &forged));
        assert!(!allowed(wire.link, read, &ballot));
        assert!(!allowed(wire.link, "host.homeRepo.save", &ballot));

        let binding = "a".repeat(64);
        let event = json!({
            "binding":binding,"generation":1,"head":"b".repeat(40),"sync":"clean",
            "pendingProposals":0,"indexReady":true
        });
        let send = |link, binding: &str, rights: &HomeRepoGrant, data: &Value| {
            devices.send_home_repo_change(&peer, link, binding, rights, data)
        };
        assert!(!send(wire.link, "other", &grant, &event));
        assert!(!send(
            wire.link,
            &binding,
            &HomeRepoGrant::default(),
            &event
        ));
        let mut sensitive = event.clone();
        sensitive["error"] = json!("private details");
        assert!(!send(wire.link, &binding, &grant, &sensitive));
        assert!(send(wire.link, &binding, &grant, &event));
        assert_eq!(wire.event("host.homeRepo.changed").await, event);

        wire.item_policy("owner", true);
        assert!(!allowed(wire.link, "host.homeRepo.manage", &ballot));
        assert!(!send(wire.link, &binding, &grant, &event));
        assert!(!allowed(wire.link, read, &request));
        wire.item_policy("other", false);
        assert!(!allowed(wire.link, read, &request));
        wire.item_policy("owner", false);
        let old_link = wire.link;
        wire.reconnect().await;
        assert!(!allowed(old_link, "host.homeRepo.manage", &ballot));
        assert!(!allowed(old_link, read, &request));
        assert!(!send(old_link, &binding, &grant, &event));
        assert!(allowed(wire.link, read, &request));
        assert_eq!(devices.home_repo_peer_key(&peer).unwrap(), key);
        devices
            .peers
            .relock()
            .update(&peer, vec![("pairedAt".into(), Some(json!(2)))])
            .unwrap();
        let new_pair = devices.home_repo_peer_key(&peer).unwrap();
        assert_ne!(key, new_pair);
        assert!(!allowed(wire.link, read, &request));
        wire.reconnect().await;
        assert!(allowed(wire.link, read, &request));
        wire.replace_key("replacement");
        assert_ne!(devices.home_repo_peer_key(&peer).unwrap(), new_pair);
        assert!(!allowed(wire.link, read, &request));
        wire.revoke();
        assert!(devices.home_repo_peer_key(&peer).is_none());
        assert!(!allowed(wire.link, read, &request));
    }
}
