//! Settings exposes only the public fields of paired records. The native channel and main's
//! synchronous mirror share the peer rows and every client's host view.

use super::{Devices, Inner};
use crate::server::Fault;
use momo_base::relock::Relock;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Public listener and peer state. The caller fills the quota from its ledger at read time so
/// that another process's reservations and the local day boundary are reflected immediately.
pub(super) fn host_state(
    inner: &Inner,
    peers: &[Map<String, Value>],
    policy: Option<u64>,
) -> Value {
    let host = &inner.host;
    let versions: HashMap<_, _> = host
        .links
        .iter()
        .filter(|_| host.running)
        .map(|link| (link.device.as_str(), &link.version))
        .collect();
    let mut used_by = Vec::new();
    let peers: Vec<_> = peers.iter().map(|peer| {
        let id = peer["deviceId"].as_str().unwrap_or_default();
        let version = versions.get(id);
        if version.is_some() || inner.running_peers.contains(id) {
            used_by.push(&peer["name"]);
        }
        json!({
            "deviceId": id, "name": peer["name"], "login": peer.get("login"),
            "lastSeenAt": peer.get("lastSeenAt"), "online": version.is_some(), "appVersion": version,
        })
    }).collect();
    json!({
        "name": inner.name, "enabled": inner.host_enabled,
        "port": host.port, "addresses": host.addresses(), "listenError": host.listen_error,
        "keepAwake": inner.keep_awake_enabled, "keepingAwake": policy.is_some_and(crate::keepawake::held),
        "peers": peers, "usedBy": used_by,
    })
}

impl Devices {
    /// Only the public identity and the live link generation. Bot mirrors should
    /// never have to read the quota journals or copy the devices' credentials.
    pub fn paired_hosts(&self) -> Vec<(String, String, Option<u64>)> {
        let records = self.hosts.relock().list();
        records
            .iter()
            .filter_map(|host| {
                let device = host["deviceId"].as_str()?;
                let client = self.inner().clients.get(device).cloned();
                let name = client.as_ref().map_or_else(
                    || host["name"].as_str().unwrap_or(device).to_owned(),
                    |client| client.host_name(),
                );
                let link = client
                    .filter(|c| c.state() == super::client::LinkState::Online)
                    .and_then(|c| c.current_link());
                Some((device.to_owned(), name, link))
            })
            .collect()
    }

    pub fn paired_name(&self, peer: &str) -> Option<String> {
        let row = self.peers.relock().get(peer)?;
        Some(row["name"].as_str().unwrap_or(peer).to_owned())
    }

    /// The devices paired with this computer, by the public identity its own settings show.
    pub fn paired_peers(&self) -> Value {
        let peers = self.peers.relock().list();
        let inner = self.inner();
        let rows = peers.iter().map(|peer| {
            let online = inner.host.running
                && inner
                    .host
                    .links
                    .iter()
                    .any(|link| peer["deviceId"] == link.device.as_str());
            json!({"deviceId": peer["deviceId"], "name": peer["name"], "online": online})
        });
        rows.collect()
    }

    pub fn connected_links(&self) -> Vec<u64> {
        self.inner().host.links.iter().map(|link| link.id).collect()
    }

    pub fn settings_host(&self, host: &Map<String, Value>) -> Value {
        let id = host["deviceId"].as_str().unwrap_or_default();
        let client = self.inner().clients.get(id).cloned();
        client.map_or_else(
            || json!({"deviceId": id, "name": host["name"], "state": "offline"}),
            |client| client.settings_view(),
        )
    }

    /// Quota snapshots are local files and may include many receipts. Read them off the async runtime.
    pub async fn settings_state(self: &Arc<Self>) -> Result<Value, Fault> {
        let devices = Arc::clone(self);
        tokio::task::spawn_blocking(move || devices.read_settings())
            .await
            .map_err(Fault::internal)?
    }

    fn read_settings(&self) -> Result<Value, Fault> {
        let peers = self.peers.relock().list();
        let hosts = self.hosts.relock().list();
        let order = self.order.relock().view(&super::host_ids(&hosts));
        let (mut host, phase, forgotten) = {
            let inner = self.inner();
            (
                host_state(&inner, &peers, self.keep_awake),
                inner.phase,
                inner.forgotten.clone(),
            )
        };
        let quota = super::super::quota::peer_views(&self.user_data, &peers)?;
        for (peer, quota) in host["peers"]
            .as_array_mut()
            .expect("peer list")
            .iter_mut()
            .zip(quota)
        {
            peer["limits"] = quota["limits"].clone();
            peer["usage"] = quota["usage"].clone();
        }
        Ok(json!({
            "host": host,
            "hosts": hosts.iter().map(|record| self.settings_host(record)).collect::<Vec<_>>(),
            "tailnet": phase, "deviceSectionOrder": order, "forgotten": forgotten, "appVersion": self.app_version,
        }))
    }
}
