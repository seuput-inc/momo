//! One ordered bot mirror per connected host. A signal received during a read
//! requests its successor. Dropping the link discards any reply still in flight.
use super::*;
use crate::remote::devices::client::{FeedAccess, FeedNotice};
use crate::remote::devices::{self, Devices, host_call, notices};
use crate::routines::{item_feeds, room_feeds};
use std::time::Duration;

pub(super) struct Source {
    name: String,
    link: Option<u64>,
    refresh: Option<watch::Sender<Demand>>,
}

#[derive(Clone, Copy, Default)]
struct Demand {
    legacy: bool,
    // A missed delta needs a fresh legacy copy. Ordinary protocol 2 notices
    // share the wakeup but leave this number alone.
    reseed: u64,
    notice: Option<FeedNotice>,
}

pub(crate) fn control_devices() -> Vec<Value> {
    active().map_or_else(Vec::new, |svc| {
        svc.bots.hosts.relock().iter().map(|(id, source)| {
            json!({"id":id,"name":source.name,"state":if source.link.is_some() {"online"} else {"offline"}})
        }).collect()
    })
}

pub(crate) fn notify(method: &str, args: &Value) -> Value {
    let Some(svc) = active() else {
        return Value::Null;
    };
    match method {
        "botsShared" => {
            if let Some(links) = svc.links() {
                let readers = svc.bots.readers.relock();
                links.announce_links(
                    |_, link| readers.legacy.contains(&link),
                    notices::BOTS_EVENT,
                    args["change"].clone(),
                );
            }
        }
        "botsRoomPostTo" => {
            let sent = svc.links().is_some_and(|links| {
                links.announce(
                    |id| args["device"] == id,
                    notices::BOTS_ROOM_EVENT,
                    args["post"].clone(),
                ) > 0
            });
            return json!({"sent":sent});
        }
        "botsChanged" => item_feeds::legacy_state(&args["state"]),
        "itemsV2Changed" => {
            crate::pool::retry_merged_builds();
            item_feeds::changed(None, false);
            if args["localOnly"] != true
                && let Some(links) = svc.links()
            {
                let mut readers = svc.bots.readers.relock();
                readers.revision += 1;
                links.announce_links(
                    |_, link| readers.feeds.contains(&link),
                    notices::ITEMS_V2_CHANGED,
                    json!({"protocol":2}),
                );
            }
            if args["botHomes"] == true {
                svc.bots.homes_changed.notify_waiters();
            }
        }
        _ => {}
    }
    Value::Null
}

impl Services {
    pub(in crate::hub::desktop) fn legacy_demand(&self, active: bool) {
        {
            let mut readers = self.bots.readers.relock();
            readers.local = active;
            if let Some(control) = self.control() {
                readers.publish(&control);
            }
        }
        for source in self.bots.hosts.relock().values() {
            if let Some(refresh) = &source.refresh {
                refresh.send_modify(|demand| demand.legacy = active);
            }
        }
    }

    pub(in crate::hub::desktop) fn bots_state(self: &Arc<Self>, pending: &mut JoinSet<()>) {
        let (Some(links), Some(control)) = (self.links(), self.control()) else {
            return;
        };
        let legacy = {
            let mut readers = self.bots.readers.relock();
            let online = links.connected_links();
            readers.legacy.retain(|link| online.contains(link));
            readers.feeds.retain(|link| online.contains(link));
            readers.publish(&control);
            readers.local
        };
        let current = links.paired_hosts();
        let mut sources = self.bots.hosts.relock();
        sources.retain(|device, _| current.iter().any(|(id, _, _)| device == id));
        let kept = control.across().copies.sources();
        for row in kept {
            if !current.iter().any(|(id, _, _)| row["device"] == *id) {
                control.bots_remote(&json!({"device":row["device"],"forget":true}));
            }
        }
        for (device, name, link) in current {
            if sources
                .get(&device)
                .is_some_and(|s| s.name == name && s.link == link)
            {
                continue;
            }
            control.bots_remote(&json!({"device":device,"name":name,"online":link.is_some()}));
            if let Some(source) = sources.get_mut(&device).filter(|s| s.link == link) {
                source.name = name;
                continue;
            }
            let mut source = Source {
                name,
                link,
                refresh: None,
            };
            if let Some(link) = link {
                let (tx, rx) = watch::channel(Demand {
                    legacy,
                    ..Demand::default()
                });
                source.refresh = Some(tx);
                let svc = self.clone();
                let id = device.clone();
                let links = links.clone();
                pending.spawn(async move {
                    svc.follow(&links, id, link, rx).await;
                });
            }
            if link.is_none() {
                room_feeds::host_gone(&device);
            }
            sources.insert(device.clone(), source);
            item_feeds::changed(Some(&device), true);
        }
    }

    pub(in crate::hub::desktop) fn bot_notice(
        self: &Arc<Self>,
        pending: &mut JoinSet<()>,
        data: &Value,
    ) {
        if !matches!(
            data["kind"].as_str(),
            Some("itemsV2" | "bots" | "botsRoom" | "roomLive")
        ) {
            return;
        }
        let Some(client) = data["client"].as_u64().and_then(devices::client_of) else {
            return;
        };
        let device = &client.device_id;
        let Some(control) = self.control() else {
            return;
        };
        let sources = self.bots.hosts.relock();
        let Some(source) = sources.get(device) else {
            return;
        };
        let Some(refresh) = &source.refresh else {
            return;
        };
        let legacy = refresh.borrow().legacy;
        match data["kind"].as_str() {
            Some("itemsV2") => {
                let (Some(link), Some(generation)) =
                    (data["link"].as_u64(), data["generation"].as_u64())
                else {
                    return;
                };
                if source.link != Some(link)
                    || !self
                        .links()
                        .is_some_and(|links| client.item_owner_on(&links, link))
                {
                    return;
                }
                let notice = FeedNotice {
                    client: client.id,
                    link,
                    generation,
                };
                refresh.send_modify(|demand| demand.notice = Some(notice));
                item_feeds::peer_changed(device, notice);
            }
            Some("bots") if legacy => {
                let applied = control.bots_remote(&json!({"device":device,"name":source.name,"online":true,"change":data["data"]}));
                if applied["applied"] != true {
                    refresh.send_modify(|demand| demand.reseed += 1);
                }
            }
            Some("botsRoom") => {
                let mut post = data["data"].clone();
                post["device"] = json!(device);
                pending.spawn(async move {
                    let _ = control.bots_room_post(&post).await;
                });
            }
            // No page shows that room any more: its host stops telling.
            Some("roomLive") if !room_feeds::relay(device, &data["data"]) => {
                let room = data["data"]["room"].as_str().unwrap_or("");
                let (ask, device) = (room_feeds::watch_request(room, false), device.clone());
                pending.spawn(async move {
                    let _ = control.host.bots_on(&device, &ask).await;
                });
            }
            _ => {}
        }
    }

    async fn follow(
        self: &Arc<Self>,
        links: &Devices,
        device: String,
        link: u64,
        mut refresh: watch::Receiver<Demand>,
    ) {
        let mut since = None;
        let mut failures = 0;
        let mut listed = None;
        let mut consumed = None;
        // The host tells what a room's members do per link: the rooms shown here are asked for on this one.
        for room in room_feeds::watched_on(&device) {
            let ask = json!({"request": room_feeds::watch_request(&room, true)});
            let _ = host_call::request_in(links, &device, "host.bots.command", ask, None).await;
        }
        loop {
            let demand = *refresh.borrow_and_update();
            let mut query = json!({"protocol":2,"action":"itemsFeed"});
            if let Some(version) = since.take() {
                query["since"] = version;
            }
            // The same watch also wakes for a legacy list and for retries. Only the first
            // delta after a new item notice can join the viewers of this host.
            let automatic = demand
                .notice
                .filter(|notice| Some(*notice) != consumed && query["since"].is_string())
                .map(|notice| (notice, FeedAccess::Owner));
            consumed = demand.notice;
            let read = host_call::items_in(links, &device, query, Some(link), automatic).await;
            let mut ok = false;
            if let Ok(feed) = read
                && feed["protocol"] == 2
                && feed["version"].is_string()
            {
                let Some(applied) = self.apply(&device, link, "feed", &feed) else {
                    return;
                };
                if applied {
                    since = Some(feed["version"].clone());
                    ok = true;
                }
            }
            if refresh.has_changed().is_err() {
                return;
            }
            if demand.legacy && listed != Some(demand.reseed) {
                let read =
                    host_call::request_in(links, &device, "host.bots.list", json!({}), None).await;
                if let Ok(whole) = read
                    && whole["version"].is_string()
                    && whole["state"]["bots"].is_array()
                    && whole["state"]["items"].is_array()
                {
                    let Some(applied) = self.apply(&device, link, "change", &whole) else {
                        return;
                    };
                    if applied {
                        listed = Some(demand.reseed);
                    } else {
                        ok = false;
                    }
                } else {
                    ok = false;
                }
            } else if !demand.legacy && listed.is_some() {
                let _ = host_call::request_in(links, &device, "host.bots.unlist", json!({}), None)
                    .await;
                listed = None;
            }
            if ok {
                failures = 0;
            }
            tokio::select! {
                result = refresh.changed() => {
                    if result.is_err() { return; }
                    failures = 0;
                },
                () = tokio::time::sleep(Duration::from_secs(1 << failures)), if !ok && failures < 3 => {
                    failures += 1;
                }
            }
        }
    }

    fn apply(&self, device: &str, link: u64, field: &str, read: &Value) -> Option<bool> {
        let sources = self.bots.hosts.relock();
        let source = sources.get(device).filter(|s| s.link == Some(link))?;
        let result = self
            .control()?
            .bots_remote(&json!({"device":device,"name":source.name,"online":true,(field):read}));
        Some(result["applied"] == true)
    }
}
