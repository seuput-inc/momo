//! The client of each pinned desktop link drives both directions. A host
//! announces changes without data. The client asks for the host's record
//! first, so an older host or one refusing this peer is never sent ours.
//! This is separate from page requests, document subscriptions and grants.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use futures_util::future::BoxFuture;
use momo_base::relock::Relock;
use serde_json::Value;

use super::{Devices, client::Client, notices::HOME_BINDING_CHANGED};
use crate::server::Fault;
use crate::web::devices::Blocks;

pub(super) const ROLE_EXCHANGE: &str = "orchestration.roles.exchange";
pub(super) const ROLE_CHANGED: &str = "orchestration.roles.changed";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Exchange {
    Home,
    Roles,
}
use Exchange::{Home, Roles};

impl Exchange {
    fn state(self, devices: &Devices) -> &State {
        match self {
            Home => &devices.home_binding,
            Roles => &devices.roles,
        }
    }
}

pub(super) const HOME_BINDING_EXCHANGE: &str = "homeRepo.binding.exchange";

/// Also checked by the service during local verification and before commit.
pub type Check = Arc<dyn Fn() -> bool + Send + Sync>;
/// Read (None) or validate and merge one record. Returns the winner, or
/// null for a device with no history, and whether this input advanced it.
pub type Handler = Arc<
    dyn Fn(Option<Value>, Check) -> BoxFuture<'static, Result<(Value, bool), Fault>> + Send + Sync,
>;

#[derive(Default)]
pub(super) struct State {
    handler: OnceLock<Handler>,
    /// One exchange and at most one queued refresh per live connection.
    active: Mutex<HashMap<u64, bool>>,
    #[cfg(any(test, feature = "test-support"))]
    rounds: std::sync::atomic::AtomicU64,
    #[cfg(any(test, feature = "test-support"))]
    finished: tokio::sync::Notify,
}

pub(super) fn refused() -> Fault {
    Fault::new("remote_blocked", "This device cannot exchange settings")
}

impl Devices {
    // Only nodes identified as our own by Tailscale may exchange roles.
    // A shared computer can be allowed to connect without being ours.
    pub(super) fn update_owner_nodes(&self, status: Option<&Value>) {
        let mut nodes = HashMap::new();
        if let Some(status) = status
            && let Some(login) = status["login"].as_str().filter(|s| !s.trim().is_empty())
            && let Some(peers) = status["peers"].as_array()
        {
            for peer in peers {
                if let Some(node) = peer["nodeId"].as_str().filter(|s| !s.is_empty())
                    && peer["login"]
                        .as_str()
                        .is_some_and(|other| other.eq_ignore_ascii_case(login))
                {
                    nodes.insert(node.to_owned(), login.to_owned());
                }
            }
        }
        let mut old = self.owner_nodes.relock();
        if *old != nodes {
            *old = nodes;
            drop(old);
            self.roles_changed();
        }
    }

    fn own_node(&self, device: &str, inbound: bool) -> bool {
        let store = if inbound { &self.peers } else { &self.hosts };
        let Some(row) = store.relock().get(device) else {
            return false;
        };
        let Some(node) = super::text(&row, "nodeId") else {
            return false;
        };
        let Some(login) = self.owner_nodes.relock().get(&node).cloned() else {
            return false;
        };
        if inbound {
            return super::text(&row, "login").is_some_and(|s| s.eq_ignore_ascii_case(&login));
        }
        crate::web::store::stores(&self.user_data)
            .blocks
            .check(Some(&node), Some(&login))
            .is_none()
    }

    pub fn bind_roles(&self, handler: Handler) {
        if self.roles.handler.set(handler).is_ok() {
            self.roles_changed();
        }
    }

    pub fn roles_changed(&self) {
        self.spread(Roles, None);
    }

    /// A link may have come up before the profile finished opening.
    pub fn bind_home_binding(&self, handler: Handler) {
        if self.home_binding.handler.set(handler).is_ok() {
            self.home_binding_changed();
        }
    }

    /// Only owner edits call this. Received records retain their original
    /// version and are forwarded below only when they advanced this device.
    pub fn home_binding_changed(&self) {
        self.spread(Home, None);
    }

    fn spread(&self, kind: Exchange, except: Option<&str>) {
        let (peers, hosts) = {
            let inner = self.inner();
            if inner.disposed || kind.state(self).handler.get().is_none() {
                return;
            }
            let peers = inner
                .host
                .links
                .iter()
                .filter(|p| Some(p.device.as_str()) != except)
                .map(|p| (p.device.clone(), p.id))
                .collect::<Vec<_>>();
            let hosts = inner
                .clients
                .values()
                .filter(|c| Some(c.device_id.as_str()) != except)
                .cloned()
                .collect::<Vec<_>>();
            (peers, hosts)
        };
        for (peer, link) in peers {
            if kind == Home || self.own_node(&peer, true) {
                let event = match kind {
                    Home => HOME_BINDING_CHANGED,
                    Roles => ROLE_CHANGED,
                };
                self.send_pinned_notice(&peer, link, event, &Value::Null);
            }
        }
        for client in hosts {
            if let Some(link) = client.current_link() {
                self.exchange(kind, &client.device_id, link);
            }
        }
    }

    async fn merge_record(
        &self,
        kind: Exchange,
        from: &str,
        record: &Value,
        check: &Check,
    ) -> Result<Value, Fault> {
        if !check() || !(record.is_null() || record.is_object()) {
            return Err(refused());
        }
        let handler = kind.state(self).handler.get().ok_or_else(refused)?;
        let incoming = (!record.is_null()).then(|| record.clone());
        let (winner, advanced) = handler(incoming, check.clone())
            .await
            .map_err(|_| refused())?;
        if !check() {
            return Err(refused());
        }
        if advanced {
            self.spread(kind, Some(from));
        }
        Ok(winner)
    }

    pub(super) async fn serve_record(
        &self,
        kind: Exchange,
        link: u64,
        record: &Value,
    ) -> Result<Value, Fault> {
        let peer = self.inner().host.peer(link).ok_or_else(refused)?;
        let devices = self.me.clone();
        let from = peer.clone();
        let check: Check = Arc::new(move || {
            devices.upgrade().is_some_and(|d| {
                d.allows_home_link(&from, link) && (kind == Home || d.own_node(&from, true))
            })
        });
        self.merge_record(kind, &peer, record, &check).await
    }

    /// The initial exchange and later notices are both tied to the socket
    /// that delivered them. A replacement connection starts its own round.
    pub(super) fn exchange(&self, kind: Exchange, host: &str, link: u64) {
        if kind.state(self).handler.get().is_none() || self.home_repo_link(host) != Some(link) {
            return;
        }
        let Some(client) = self.inner().clients.get(host).cloned() else {
            return;
        };
        let mut active = kind.state(self).active.relock();
        if let Some(again) = active.get_mut(&link) {
            *again = true;
            return;
        }
        active.insert(link, false);
        let devices = self.this();
        tokio::spawn(async move {
            loop {
                #[cfg(any(test, feature = "test-support"))]
                kind.state(&devices)
                    .rounds
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                devices.exchange_once(kind, &client, link).await;
                let mut active = kind.state(&devices).active.relock();
                if active.remove(&link) != Some(true) {
                    #[cfg(any(test, feature = "test-support"))]
                    kind.state(&devices).finished.notify_waiters();
                    return;
                }
                active.insert(link, false);
            }
        });
    }

    async fn exchange_once(&self, kind: Exchange, client: &Arc<Client>, link: u64) {
        let devices = self.me.clone();
        let host = client.device_id.clone();
        let check: Check = Arc::new(move || {
            devices.upgrade().is_some_and(|d| {
                d.home_repo_link(&host) == Some(link) && (kind == Home || d.own_node(&host, false))
            }) && super::super::has_link(link)
        });
        if !check() {
            return;
        }
        let method = match kind {
            Home => HOME_BINDING_EXCHANGE,
            Roles => ROLE_EXCHANGE,
        };
        let ask = |params| client.request_on(Some(link), method, params, None);
        let Ok(theirs) = ask(Value::Null).await else {
            return;
        };
        let Ok(ours) = self
            .merge_record(kind, &client.device_id, &theirs, &check)
            .await
        else {
            return;
        };
        if !ours.is_null()
            && ours != theirs
            && check()
            && let Ok(winner) = ask(ours.clone()).await
            && winner != ours
            && !winner.is_null()
        {
            // The host changed between the read and our offer.
            let _ = self
                .merge_record(kind, &client.device_id, &winner, &check)
                .await;
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl State {
    pub(super) fn rounds(&self) -> u64 {
        self.rounds.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn idle(&self) -> bool {
        self.active.relock().is_empty()
    }

    pub(super) async fn wait_idle(&self) {
        loop {
            let finished = self.finished.notified();
            if self.idle() {
                return;
            }
            finished.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::devices::{
        host_call, instance, notices,
        routes::{DESKTOP_METHODS, Loopback, LoopbackNetwork},
    };
    use crate::server::Events;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::sync::{Notify, mpsc};

    #[tokio::test]
    async fn server_rechecks_the_pairing_and_never_dispatches_binding_as_page_rpc() {
        assert!(!DESKTOP_METHODS.contains(&HOME_BINDING_EXCHANGE));
        assert!(notices::notice(HOME_BINDING_CHANGED, &json!({"op":"disconnect"})).is_none());
        let dir = tempfile::tempdir().unwrap();
        let mut wire = Loopback::open(dir.path(), Events::capture().0, |_, _, _, _, _, _| {
            Box::pin(async { unreachable!("desktop RPC received a binding") })
        })
        .await;
        let devices = instance(wire.id).unwrap();
        let change = json!({"state":"disconnected"});
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, Value::Null).await["ok"],
            false
        );
        let (seen, mut received) = mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let proceed = release.clone();
        devices.bind_home_binding(Arc::new(move |record, check| {
            assert!(check());
            seen.send((record, check)).unwrap();
            let proceed = proceed.clone();
            Box::pin(async move {
                proceed.notified().await;
                Ok((json!({"version":1}), false))
            })
        }));
        assert_eq!(wire.event(HOME_BINDING_CHANGED).await, Value::Null);
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, json!([])).await["ok"],
            false
        );
        let id = wire
            .send_request(HOME_BINDING_EXCHANGE, change.clone())
            .await;
        let (record, check) = received.recv().await.unwrap();
        assert_eq!(record, Some(change.clone()));
        wire.item_policy("owner", true);
        assert!(!check());
        release.notify_one();
        let answer = wire.response(id).await;
        assert_eq!(answer["error"]["code"], "remote_blocked");
        assert!(answer.get("result").is_none());
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, change.clone()).await["ok"],
            false
        );
        wire.item_policy("other", false);
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, Value::Null).await["ok"],
            false
        );
        wire.item_policy("owner", false);
        wire.replace_key("changed");
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, change.clone()).await["ok"],
            false
        );
        wire.revoke();
        assert_eq!(
            wire.request(HOME_BINDING_EXCHANGE, change).await["ok"],
            false
        );
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn unsupported_or_blocked_host_receives_no_record_and_its_reply_requires_the_same_pin() {
        let _serial = crate::clock::TEST_CLOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let mut net = LoopbackNetwork::open(dir.path()).await;
        let local = Arc::new(AtomicU64::new(0));
        let calls = local.clone();
        net.devices[1].bind_home_binding(Arc::new(move |_, check| {
            assert!(check());
            calls.fetch_add(1, Ordering::Relaxed);
            Box::pin(async { Ok((json!({"version":1}), false)) })
        }));
        net.connect(1).await;
        net.wait_idle().await;
        assert_eq!(net.exchanges(), 1);
        assert_eq!(local.load(Ordering::Relaxed), 0);
        assert!(
            host_call::request_in(
                &net.devices[1],
                &net.ids[0],
                HOME_BINDING_EXCHANGE,
                json!({"op":"connect"}),
                None
            )
            .await
            .is_err()
        );

        let host = &net.devices[0];
        *host.item_policy.relock() = Some((vec!["owner".into()], true));
        let (seen, mut received) = mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let proceed = release.clone();
        host.bind_home_binding(Arc::new(move |record, _| {
            assert!(record.is_none(), "a refused peer sent repository metadata");
            seen.send(()).unwrap();
            let proceed = proceed.clone();
            Box::pin(async move {
                proceed.notified().await;
                Ok((Value::Null, false))
            })
        }));
        net.devices[1].home_binding_changed();
        net.wait_idle().await;
        assert_eq!(net.exchanges(), 2);
        assert_eq!(local.load(Ordering::Relaxed), 0);
        assert!(received.try_recv().is_err());

        *host.item_policy.relock() = Some((vec!["owner".into()], false));
        host.home_binding_changed();
        received.recv().await.unwrap();
        net.devices[1].hosts.relock().remove(&net.ids[0]).unwrap();
        release.notify_one();
        net.wait_idle().await;
        assert_eq!(net.exchanges(), 3);
        assert_eq!(local.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn role_sync_requires_owner_nodes_and_rechecks_the_pin_on_reconnect() {
        let _serial = crate::clock::TEST_CLOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let mut net = LoopbackNetwork::open(dir.path()).await;
        let records = [1, 2, 3].map(|v| Arc::new(AtomicU64::new(v)));
        for (device, record) in net.devices.iter().zip(records.iter().cloned()) {
            device.bind_roles(Arc::new(move |incoming, check| {
                assert!(check());
                let offered = incoming
                    .and_then(|v| v["time"].as_u64())
                    .unwrap_or_default();
                let old = record.fetch_max(offered, Ordering::Relaxed);
                Box::pin(async move { Ok((json!({"time":old.max(offered)}), old < offered)) })
            }));
        }
        let status = json!({"login":"owner","peers":[
            {"nodeId":net.ids[0],"login":"owner"},
            {"nodeId":net.ids[1],"login":"owner"},
            {"nodeId":net.ids[2],"login":"someone-else"}]});
        for device in &net.devices {
            device.update_owner_nodes(Some(&status));
        }
        net.connect(1).await;
        net.connect(2).await;
        net.wait_idle().await;
        let values = || records.each_ref().map(|r| r.load(Ordering::Relaxed));
        assert_eq!(values(), [2, 2, 3]);
        records[0].store(4, Ordering::Relaxed);
        net.devices[0].roles_changed();
        net.wait_idle().await;
        assert_eq!(values(), [4, 4, 3]);
        net.disconnect(1);
        records[1].store(5, Ordering::Relaxed);
        *net.devices[0].item_policy.relock() = Some((vec!["owner".into()], true));
        net.connect(1).await;
        net.wait_idle().await;
        assert_eq!(values(), [4, 5, 3]);
        *net.devices[0].item_policy.relock() = Some((vec!["owner".into()], false));
        net.disconnect(1);
        net.connect(1).await;
        net.wait_idle().await;
        assert_eq!(values(), [5, 5, 3]);
        net.devices[1].update_owner_nodes(None);
        records[0].store(6, Ordering::Relaxed);
        net.devices[0].roles_changed();
        net.wait_idle().await;
        assert_eq!(values(), [6, 5, 3]);
        assert!(
            host_call::request_in(&net.devices[1], &net.ids[0], ROLE_EXCHANGE, json!({}), None)
                .await
                .is_err()
        );
    }
}
