//! Who may use this computer, per connection (was `RemoteDevices.#gate` and `#admit` in `src/main/remote/devices.ts`
//! and `RemoteHost.#bindDevice` in `host-server.ts`). The gate: a tailnet address (loopback too in a test build),
//! a node `tailscale whois` names with a login, that login on Mobile web's allowed list (this computer's own login
//! when the list is unset), and its node not blocked. The record: a
//! node holds one device and one key (TOFU), a code-paired record binds to the first node it connects from with its
//! old key, and a new device is recorded only once the person approved it when they asked to be asked (`admit`).

use serde_json::{Map, Value, json};

use super::super::tailnet;
use super::{Devices, instance, text};
use crate::clock;
use crate::fs::order::js_trim;
use crate::web;
use crate::web::deps::{PairingDetails, PairingOutcome};
use crate::web::devices::Blocks;
use momo_base::relock::Relock;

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
        #[cfg(feature = "test-support")]
        if let Some(policy) = self.item_policy.relock().clone() {
            return allowed(policy);
        }
        self.native_access
            && self
                .native_policy(&record["nodeId"], &pin.login)
                .is_some_and(allowed)
    }

    pub fn send_item_check(&self, peer: &str, link: u64, data: &Value) -> bool {
        let event = super::notices::ITEM_CHECK_EVENT;
        let Some((_, checked)) = super::notices::notice(event, data) else {
            return false;
        };
        self.allows_item_peer(peer, link)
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
