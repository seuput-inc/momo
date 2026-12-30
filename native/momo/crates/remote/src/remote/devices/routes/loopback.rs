//! A paired socket at the end of hello. Use the production frame codec,
//! host router, peer record, cancellation and event queue in desktop tests.
use super::{Desktop, host_router};
use crate::remote::{
    self, devices,
    link::{Conn, LinkOptions},
};
use crate::server::{Call, Events, Scope};
use momo_base::relock::Relock;
use serde_json::{Value, json, value::to_raw_value};
use std::{path::Path, sync::Arc, time::Duration};

pub struct Loopback {
    pub id: u64,
    pub host: String,
    pub peer: String,
    pub link: u64,
    owns_host: bool,
    client: Conn,
    pending: Vec<Value>,
    next: u64,
}

impl Loopback {
    async fn device(profile: &Path, events: Events) -> Arc<devices::Devices> {
        let call = |p| Call {
            params: to_raw_value(&p).unwrap(),
            bin: None,
            events: events.clone(),
            scope: Scope::detached(),
        };
        let identity = remote::load_identity(call(json!({"userData":profile})))
            .await
            .unwrap();
        let identity: Value = serde_json::from_str(identity.result.get()).unwrap();
        let host = identity["deviceId"].as_str().unwrap().to_string();
        let reply = devices::open(call(
            json!({"identity":host,"userData":profile,"appVersion":"1.0.0","loopback":true}),
        ))
        .await
        .unwrap();
        let id = serde_json::from_str::<Value>(reply.result.get()).unwrap()["devices"]
            .as_u64()
            .unwrap();
        let book = devices::instance(id).unwrap();
        *book.item_policy.relock() = Some((vec!["owner".into()], false));
        book
    }
    pub async fn open(profile: &Path, events: Events, handler: Desktop) -> Self {
        let book = Self::device(profile, events).await;
        book.bind_desktop(handler);
        Self::paired(&book, "12345678-1234-4321-89ab-123456789abc", true).await
    }
    /// A second device on this host. Keep the original socket alive for the fixture.
    pub async fn second_peer(&self) -> Self {
        let book = devices::instance(self.id).unwrap();
        Self::paired(&book, "23456789-1234-4321-89ab-123456789abc", false).await
    }
    async fn paired(book: &devices::Devices, peer: &str, owns_host: bool) -> Self {
        let id = book.id;
        let host = book.identity.device_id.clone();
        let peer = peer.to_owned();
        let row =
            json!({"deviceId":peer,"name":"Laptop","staticPub":"key","nodeId":"node","login":"owner","pairedAt":1})
                .as_object()
                .unwrap()
                .clone();
        book.peers.relock().put(row.clone()).unwrap();
        let (link, client) = Self::connect(id, &peer).await;
        Self {
            id,
            host,
            peer,
            link,
            owns_host,
            client,
            pending: vec![],
            next: 0,
        }
    }
    async fn connect(id: u64, peer: &str) -> (u64, Conn) {
        let book = devices::instance(id).unwrap();
        let row = book.peers.relock().get(peer).unwrap();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let (client, server) = tokio::join!(
            tokio::net::TcpStream::connect(listener.local_addr().unwrap()),
            listener.accept()
        );
        let link = remote::next_id();
        let mut client = Conn::new(client.unwrap());
        let mut server = Conn::new(server.unwrap().0);
        client.secure(&[1; 32], &[2; 32]);
        server.secure(&[2; 32], &[1; 32]);
        let options = LinkOptions {
            listen: true,
            router: Some(host_router(id, link)),
            ..Default::default()
        };
        let handle = server.into_link(link, book.events.clone(), Default::default(), options);
        remote::state().links.insert(link, handle);
        {
            let mut inner = book.inner();
            inner.host_enabled = true;
            inner.host.running = true;
            inner.host.arriving.insert(link, (0, Some(row)));
        }
        devices::opened(id, link, "Laptop", "1.0.0", true).unwrap();
        (link, client)
    }
    pub async fn reconnect(&mut self) {
        let book = devices::instance(self.id).unwrap();
        remote::forget_link(self.link);
        book.link_closed(self.link);
        (self.link, self.client) = Self::connect(self.id, &self.peer).await;
        self.pending.clear();
    }
    pub async fn heartbeat(&mut self) {
        self.client.send(&json!({"t":"ping"})).await.unwrap();
        self.read(|frame| frame["t"] == "pong").await;
    }
    pub async fn tab_event(&mut self, rtab: &str, name: &str) -> Value {
        self.read(|f| {
            f["event"] == "tab.event" && f["data"]["rtab"] == rtab && f["data"]["name"] == name
        })
        .await["data"]["arg"]
            .take()
    }
    async fn read(&mut self, filter: impl Fn(&Value) -> bool) -> Value {
        if let Some(i) = self.pending.iter().position(&filter) {
            return self.pending.remove(i);
        }
        loop {
            let (frame, _) = self
                .client
                .receive(Duration::from_secs(10))
                .await
                .expect("host response");
            if filter(&frame) {
                return frame;
            }
            self.pending.push(frame);
        }
    }
    pub fn item_policy(&self, login: &str, blocked: bool) {
        *devices::instance(self.id).unwrap().item_policy.relock() =
            Some((vec![login.to_owned()], blocked));
    }
    pub fn replace_key(&self, key: &str) {
        devices::instance(self.id)
            .unwrap()
            .peers
            .relock()
            .update(&self.peer, vec![("staticPub".into(), Some(json!(key)))])
            .unwrap();
    }
    async fn send_id(&mut self, id: u64, method: &str, params: Value) {
        self.client.send(&json!({"t":"req","id":id,"method":method,"epoch":"87654321-1234-4321-89ab-123456789abc","params":params})).await.unwrap();
    }
    pub async fn send_request(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        self.send_id(self.next, method, params).await;
        self.next
    }
    pub async fn response(&mut self, id: u64) -> Value {
        self.read(|f| f["t"] == "res" && f["id"] == id).await
    }
    pub async fn request_id(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send_id(id, method, params).await;
        self.response(id).await
    }
    pub async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.send_request(method, params).await;
        self.response(id).await
    }
    pub async fn challenge(&mut self) -> Value {
        let id = self.next;
        let mut reply = self
            .read(|f| {
                f["t"] == "evt" && f["event"] == "host.item.check"
                    || f["t"] == "res" && f["id"] == id
            })
            .await;
        assert_eq!(
            reply["t"], "evt",
            "command ended without an owner check: {reply}"
        );
        reply["data"].take()
    }
    pub async fn event(&mut self, name: &str) -> Value {
        self.read(|f| f["t"] == "evt" && f["event"] == name).await["data"].take()
    }
    pub fn revoke(&self) {
        devices::instance(self.id)
            .unwrap()
            .peers
            .relock()
            .remove(&self.peer)
            .unwrap();
    }
}
impl Drop for Loopback {
    fn drop(&mut self) {
        remote::forget_link(self.link);
        if self.owns_host {
            devices::INSTANCES.relock().remove(&self.id);
            remote::state().identities.remove(&self.host);
        }
    }
}

/// Three profiles and two encrypted connections. Device A hosts B and C.
/// Reconnect keeps the profile, its device book and the installed handler.
pub struct LoopbackNetwork {
    pub devices: [Arc<devices::Devices>; 3],
    pub ids: [String; 3],
    links: [Option<(u64, u64)>; 3],
    /// Whether the next connection speaks the attachment contract, as every current build does.
    pub attachments: bool,
}

impl LoopbackNetwork {
    pub async fn open(root: &Path) -> Self {
        Self::open_as(root, Events::capture().0).await
    }

    /// `events`: the output of the desktop that answers for device A.
    pub async fn open_as(root: &Path, events: Events) -> Self {
        let make = |name: &str, events: Events| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            async move { Loopback::device(&dir, events).await }
        };
        let other = || Events::capture().0;
        let devices = [
            make("a", events).await,
            make("b", other()).await,
            make("c", other()).await,
        ];
        let ids = devices.each_ref().map(|d| d.identity.device_id.clone());
        let host = &devices[0];
        for peer in &devices[1..] {
            let row = |d: &devices::Devices| {
                json!({
                    "deviceId": d.identity.device_id, "name": "Computer",
                    "staticPub": d.identity.keys.public, "nodeId": d.identity.device_id,
                    "login": "owner", "pairedAt": 1, "addresses": [],
                })
                .as_object()
                .unwrap()
                .clone()
            };
            host.peers.relock().put(row(peer)).unwrap();
            peer.hosts.relock().put(row(host)).unwrap();
        }
        Self {
            devices,
            ids,
            links: [None; 3],
            attachments: true,
        }
    }

    /// The link of the connected device on the side of device A.
    pub fn host_link(&self, index: usize) -> Option<u64> {
        self.links[index].map(|(server, _)| server)
    }

    pub async fn connect(&mut self, index: usize) {
        assert!(index > 0 && self.links[index].is_none());
        let peer = &self.devices[index];
        let host = &self.ids[0];
        let (server_link, mut conn) = Loopback::connect(self.devices[0].id, &self.ids[index]).await;
        conn.attachment_manifest = self.attachments;
        let client = devices::Client::new(devices::ClientOptions {
            events: peer.events.clone(),
            identity: peer.identity.clone(),
            host: peer.hosts.relock().get(host).unwrap(),
            name: "Computer".into(),
            app_version: "1.0.0".into(),
            capabilities: Default::default(),
            liveness: Default::default(),
            store: None,
            addresses: Box::new(devices::Stored),
            devices: Some(Arc::downgrade(peer)),
        });
        peer.inner().clients.insert(host.clone(), client.clone());
        let client_link = client.attach(conn, json!({"name":"Computer"}), "loopback");
        self.links[index] = Some((server_link, client_link));
    }

    pub fn disconnect(&mut self, index: usize) {
        if let Some((server, client)) = self.links[index].take() {
            let held = self.devices[index]
                .inner()
                .clients
                .remove(&self.ids[0])
                .unwrap();
            held.close();
            for link in [server, client] {
                remote::forget_link(link);
                remote::link_ended(link, remote::link::Reason::Local);
            }
        }
    }

    /// Count complete exchange rounds, including initial reads and any
    /// unexpected echoes. The offer after a read is part of the same round.
    pub fn exchanges(&self) -> u64 {
        self.devices
            .iter()
            .map(|d| d.home_binding.rounds() + d.roles.rounds())
            .sum()
    }

    /// Drain active work, then traverse each ordered socket. A harmless
    /// invalid name is answered by the router without changing the device.
    /// Every queued notice must reach the client before that answer.
    pub async fn wait_idle(&self) {
        tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                let before = self.exchanges();
                for device in &self.devices {
                    device.home_binding.wait_idle().await;
                    device.roles.wait_idle().await;
                }
                for (peer, link) in self.devices.iter().zip(&self.links) {
                    if let Some((_, link)) = link {
                        let client = peer.inner().clients[&self.ids[0]].clone();
                        let error = client
                            .request_on(Some(*link), super::PEER_NAME, Value::Null, None)
                            .await
                            .unwrap_err();
                        assert_eq!(error.code, "invalid_name");
                    }
                }
                if before == self.exchanges()
                    && self
                        .devices
                        .iter()
                        .all(|d| d.home_binding.idle() && d.roles.idle())
                {
                    break;
                }
            }
        })
        .await
        .expect("record exchange did not settle");
    }
}

impl Drop for LoopbackNetwork {
    fn drop(&mut self) {
        self.disconnect(1);
        self.disconnect(2);
        for device in &self.devices {
            devices::INSTANCES.relock().remove(&device.id);
            remote::state()
                .identities
                .remove(&device.identity.device_id);
        }
    }
}
