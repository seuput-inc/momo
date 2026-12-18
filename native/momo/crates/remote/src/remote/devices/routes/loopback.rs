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
use std::{path::Path, time::Duration};

pub struct Loopback {
    pub id: u64,
    pub host: String,
    pub peer: String,
    pub link: u64,
    client: Conn,
    pending: Vec<Value>,
    next: u64,
}

impl Loopback {
    pub async fn open(profile: &Path, events: Events, handler: Desktop) -> Self {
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
        book.bind_desktop(handler);
        *book.item_policy.relock() = Some((vec!["owner".into()], false));
        let peer = "12345678-1234-4321-89ab-123456789abc".to_string();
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
        devices::INSTANCES.relock().remove(&self.id);
        remote::forget_link(self.link);
        remote::state().identities.remove(&self.host);
    }
}
