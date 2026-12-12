//! The device end of a paired tab's Preview. Only the authenticated link on which a socket
//! opened can carry its frames. Requests enter that link's normal queue synchronously, with
//! the same deadlines and frame cap as tab commands. A reconnect never inherits a socket.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use futures_util::future::BoxFuture;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::{client::Client, host_call, tab::LinkError};
use crate::remotebytes::ports;
use crate::server::{Events, Fault, Scope};

#[derive(Clone)]
pub(crate) struct Target {
    client: Arc<Client>,
    pub(crate) link: u64,
    pub(crate) tab: String,
}

impl Target {
    pub(super) fn new(client: Arc<Client>, tab: String) -> Result<Self, Fault> {
        let link = client
            .current_link()
            .ok_or_else(|| Fault::new("remote_offline", "The device is offline"))?;
        Ok(Self { client, link, tab })
    }

    pub(crate) fn request(
        &self,
        method: &str,
        params: Value,
    ) -> BoxFuture<'static, Result<Value, LinkError>> {
        self.client
            .request_on(Some(self.link), method, params, None)
    }

    pub(crate) fn held_by(&self, client: u64, tab: &str) -> bool {
        self.client.id == client && self.tab == tab
    }

    pub(crate) fn live(&self) -> bool {
        self.client.current_link() == Some(self.link)
    }
}

pub fn host_port(device: &str, tab: String, port: u16) -> Result<String, Fault> {
    let (client, _) = host_call::paired(device)?;
    ports::stand_in(Target::new(client, tab)?, port)
}

pub fn tunnelled_loopback(url: &str) -> bool {
    ports::tunnelled_loopback(url)
}

/// A socket number belongs to the shell. Reserve it on the read loop, before the pool
/// resolves its window and tab, so Take over can cancel even a still-pending open.
struct Relay {
    events: Events,
    target: Option<Target>,
    /// Drop to wake an interrupted open. Taken when the host answers.
    opening: Option<oneshot::Sender<()>>,
}

static RELAYS: LazyLock<Mutex<HashMap<u64, Relay>>> = LazyLock::new(Mutex::default);

impl Relay {
    fn close(&self, socket: u64, tell_host: bool, lost: bool) {
        if tell_host && let Some(target) = &self.target {
            tokio::spawn(target.request("host.previewRelay.close", json!({"rtab":target.tab})));
        }
        self.events.send(
            "remotebytes.relay",
            &json!({"socket":socket,"kind":"close","lost":lost}),
        );
    }
}

fn closed() -> Fault {
    Fault::new("relay_unavailable", "The browser relay closed")
}

pub struct Opening {
    socket: u64,
    ended: oneshot::Receiver<()>,
}

pub fn reserve(socket: u64, events: Events) -> Result<Opening, Fault> {
    let mut relays = RELAYS.relock();
    if relays.contains_key(&socket) {
        return Err(closed());
    }
    let (opening, ended) = oneshot::channel();
    relays.insert(
        socket,
        Relay {
            events,
            target: None,
            opening: Some(opening),
        },
    );
    Ok(Opening { socket, ended })
}

impl Drop for Opening {
    fn drop(&mut self) {
        let mut relays = RELAYS.relock();
        if relays
            .get(&self.socket)
            .is_some_and(|r| r.opening.is_some())
            && let Some(relay) = relays.remove(&self.socket)
        {
            relay.close(self.socket, true, false);
        }
    }
}

impl Opening {
    pub async fn open(self, device: &str, tab: String, scope: &Scope) -> Result<(), Fault> {
        let (client, known) = host_call::paired(device)?;
        self.open_on(client, tab, scope, &known).await
    }

    pub(super) async fn open_on(
        mut self,
        client: Arc<Client>,
        tab: String,
        scope: &Scope,
        known: &std::collections::HashSet<String>,
    ) -> Result<(), Fault> {
        let mut answer = {
            let mut relays = RELAYS.relock();
            if !relays.contains_key(&self.socket) || scope.cancelled() {
                return Err(closed());
            }
            let target = Target::new(client, tab)?;
            // One owner per host tab. Queue the former owner's close before this open.
            relays.retain(|&socket, relay| {
                let replace = relay
                    .target
                    .as_ref()
                    .is_some_and(|old| old.link == target.link && old.tab == target.tab);
                if replace {
                    relay.close(socket, true, false);
                }
                !replace
            });
            let answer = target.request("host.previewRelay.open", json!({"rtab":target.tab}));
            relays.get_mut(&self.socket).unwrap().target = Some(target);
            answer
        };
        let interrupted = tokio::select! {
            biased;
            result = &mut answer => {
                result.map_err(|error| host_call::fault_of(error, known))?;
                RELAYS.relock().get_mut(&self.socket).ok_or_else(closed)?.opening = None;
                return Ok(());
            }
            () = scope.on_cancel() => Fault::cancelled(),
            _ = &mut self.ended => closed(),
        };
        // Leave the request's deadline running until the host answers or the client expires its waiter.
        tokio::spawn(answer);
        Err(interrupted)
    }
}

pub fn send(socket: u64, data: String) {
    let relays = RELAYS.relock();
    let Some(target) = relays
        .get(&socket)
        .filter(|relay| relay.opening.is_none())
        .and_then(|relay| relay.target.as_ref())
    else {
        return;
    };
    let answer = target.request(
        "host.previewRelay.send",
        json!({"rtab":target.tab,"data":data}),
    );
    tokio::spawn(async move {
        if answer.await.is_err() {
            close(socket);
        }
    });
}

pub fn close(socket: u64) {
    if let Some(relay) = RELAYS.relock().remove(&socket) {
        let lost = relay.target.as_ref().is_some_and(|target| !target.live());
        relay.close(socket, !lost, lost);
    }
}

pub(super) fn relay_event(link: u64, data: &Value) {
    let mut relays = RELAYS.relock();
    let Some((&socket, relay)) = relays.iter().find(|(_, relay)| {
        relay
            .target
            .as_ref()
            .is_some_and(|target| target.link == link && target.tab == data["rtab"])
    }) else {
        return;
    };
    if data["kind"] == "message" {
        relay.events.send(
            "remotebytes.relay",
            &json!({"socket":socket,"kind":"message","data":data["data"]}),
        );
    } else {
        relay.close(socket, false, false);
        relays.remove(&socket);
    }
}

pub(super) fn port_event(link: u64, data: &Value) {
    ports::receive(link, data);
}

pub(super) fn close_tab(client: u64, tab: &str) {
    end(|target| target.held_by(client, tab), false);
}

pub(super) fn link_lost(link: u64) {
    end(|target| target.link == link, true);
}

fn end(matches: impl Fn(&Target) -> bool, lost: bool) {
    ports::end(&matches);
    RELAYS.relock().retain(|&socket, relay| {
        let ended = relay.target.as_ref().is_some_and(&matches);
        if ended {
            relay.close(socket, !lost, lost);
        }
        !ended
    });
}
