//! Who reads the bot items, and the pushes that keep them current (was main's `ItemFeedViewers`, one for the desktop
//! windows in `ipc.ts` and one for the paired pages in `ws-router.ts`, over `routines.ipcPort`'s `readItemsFeed` and
//! `legacyItemsRead`).
//!
//! A viewer is one desktop window (its webContents id) or one paired page (its connection id). Its protocol 2 feed is
//! per source computer (`null`: this one): only a read that succeeded subscribes it, and a change that races its first
//! read is kept (`dirty`, reseed winning) and pushed once it succeeds. A newer read of the same viewer and source
//! supersedes an older one still waiting, and a viewer forgotten meanwhile supersedes both. Pushes are
//! `bots:itemsV2Changed {device, reseed}`, through `pages::send` to a window and the router's rules to a page.
//!
//! A legacy reader (`bots:command get`) also hears the whole `bots:state` main hands over (`routines.legacyItemsState`;
//! a paired page without the owner-only `legacyPeerRequest`). Whether this computer has any is the local legacy
//! demand: main hears each change as `routines.itemsLegacyDemand {active}` on the connection that bound
//! `routines.itemFeeds`, and sets the agent control's audience and the paired hosts' legacy reads from it.
//!
//! A viewer is forgotten when its window starts loading a page or closes (main's `routines.itemsViewerGone {window}`)
//! and when its page's connection ends (the router's `on_connection_end`). Nothing here is held across a core restart:
//! a page reads its items again when it next asks.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{LazyLock, Mutex};

use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ipc::IpcContext;
use crate::server::{Events, Fault, Registry, Reply, at_once};

pub const ITEMS_V2_CHANGED: &str = "bots:itemsV2Changed";
pub const BOTS_STATE: &str = "bots:state";

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Viewer {
    /// A desktop window, by its webContents id.
    Window(i64),
    /// A paired page, by its connection id.
    Page(String),
}

#[derive(Default)]
struct Reader {
    active: bool,
    pending: u32,
    latest: u64,
    /// A change before the first successful read: whether any asked for a reseed.
    dirty: Option<bool>,
}

struct Sources {
    /// Which subscription this is: a viewer forgotten and back is a new one.
    generation: u64,
    readers: HashMap<Option<String>, Reader>,
}

#[derive(Default)]
struct Feeds {
    next_generation: u64,
    viewers: HashMap<Viewer, Sources>,
    legacy: HashSet<Viewer>,
    /// Main's connection (`routines.itemFeeds`), where the legacy demand is told.
    main: Option<Events>,
}

static FEEDS: LazyLock<Mutex<Feeds>> = LazyLock::new(Mutex::default);

pub fn register(registry: &mut Registry) {
    // Main binds once per core and is told the current demand at once.
    registry.add("routines.itemFeeds", |call| {
        let active = {
            let mut feeds = FEEDS.relock();
            feeds.main = Some(call.events.clone());
            !feeds.legacy.is_empty()
        };
        at_once(Reply::json(&json!({ "legacy": active })))
    });
    registry.add_push("routines.itemsChanged", |push| {
        #[derive(Deserialize)]
        struct Changed {
            device: Option<String>,
            #[serde(default)]
            reseed: bool,
        }
        if let Ok(Changed { device, reseed }) = serde_json::from_str(push.params.get()) {
            changed(device.as_deref(), reseed);
        }
    });
    registry.add_push("routines.itemsViewerGone", |push| {
        #[derive(Deserialize)]
        struct Gone {
            window: i64,
        }
        if let Ok(Gone { window }) = serde_json::from_str(push.params.get()) {
            forget(&Viewer::Window(window));
        }
    });
    registry.add_push("routines.legacyItemsState", |push| {
        if let Ok(state) = serde_json::from_str::<Value>(push.params.get()) {
            legacy_state(&state);
        }
    });
    momo_remote::web::router::on_connection_end(|conn_id| {
        forget(&Viewer::Page(conn_id.to_owned()))
    });
}

/// The caller as a viewer: a paired page, or this computer's own window. An agent's caller is neither.
pub fn viewer_of(ctx: &IpcContext) -> Option<Viewer> {
    let caller = &ctx.caller;
    if let Some(conn) = caller.conn_id.as_ref().filter(|id| !id.is_empty()) {
        return Some(Viewer::Page(conn.clone()));
    }
    caller
        .window
        .filter(|window| {
            *window > 0 && caller.device_id.is_none() && caller.native_window != Some(false)
        })
        .map(Viewer::Window)
}

fn page_gone() -> Fault {
    Fault::new("failed", "The requesting page disconnected")
}

/// A paired page must still be connected when it subscribes.
fn check_live(viewer: &Viewer) -> Result<(), Fault> {
    match viewer {
        Viewer::Page(conn) if !momo_remote::web::router::connected(conn) => Err(page_gone()),
        _ => Ok(()),
    }
}

/// One feed read of `viewer` for `device`'s items: `query` answers it, and its success subscribes the viewer.
pub async fn read<F>(viewer: Viewer, device: Option<String>, query: F) -> Result<Value, Fault>
where
    F: Future<Output = Result<Value, Fault>>,
{
    check_live(&viewer)?;
    let (generation, ticket) = {
        let mut guard = FEEDS.relock();
        let feeds = &mut *guard;
        let sources = feeds.viewers.entry(viewer.clone()).or_insert_with(|| {
            feeds.next_generation += 1;
            Sources {
                generation: feeds.next_generation,
                readers: HashMap::new(),
            }
        });
        let reader = sources.readers.entry(device.clone()).or_default();
        reader.latest += 1;
        reader.pending += 1;
        (sources.generation, reader.latest)
    };
    let reply = query.await;
    let mut notice = None;
    let outcome = {
        let mut feeds = FEEDS.relock();
        let sources = feeds
            .viewers
            .get_mut(&viewer)
            .filter(|sources| sources.generation == generation);
        let Some(sources) = sources else {
            // Forgotten meanwhile (a reload, a close, a lost connection): whatever it read is no one's.
            return reply.and(Err(superseded()));
        };
        let reader = sources
            .readers
            .get_mut(&device)
            .expect("a reader in flight");
        let outcome = match reply {
            Ok(_) if reader.latest != ticket => Err(superseded()),
            Ok(value) => {
                if !reader.active {
                    reader.active = true;
                    if let Some(reseed) = reader.dirty.take() {
                        notice = Some(reseed);
                    }
                }
                Ok(value)
            }
            Err(fault) => Err(fault),
        };
        reader.pending -= 1;
        if reader.pending == 0 && !reader.active {
            sources.readers.remove(&device);
            if sources.readers.is_empty() {
                feeds.viewers.remove(&viewer);
            }
        }
        outcome
    };
    if let Some(reseed) = notice {
        send(
            &viewer,
            ITEMS_V2_CHANGED,
            &notice_of(device.as_deref(), reseed),
        );
    }
    outcome
}

fn superseded() -> Fault {
    Fault::new("failed", "Item feed read was superseded")
}

fn notice_of(device: Option<&str>, reseed: bool) -> Value {
    json!({ "device": device, "reseed": reseed })
}

/// `device`'s items changed (`None`: this computer's): every subscribed viewer of that source hears it.
pub fn changed(device: Option<&str>, reseed: bool) {
    let key = device.map(str::to_owned);
    let mut hearing = Vec::new();
    {
        let mut feeds = FEEDS.relock();
        for (viewer, sources) in &mut feeds.viewers {
            let Some(reader) = sources.readers.get_mut(&key) else {
                continue;
            };
            if reader.active {
                hearing.push(viewer.clone());
            } else {
                reader.dirty = Some(reseed || reader.dirty.unwrap_or(false));
            }
        }
    }
    let notice = notice_of(device, reseed);
    for viewer in hearing {
        send(&viewer, ITEMS_V2_CHANGED, &notice);
    }
}

/// `viewer` read the legacy `bots:state` (`bots:command get`): it hears every later one until it is forgotten.
pub fn legacy_read(viewer: Viewer) -> Result<(), Fault> {
    check_live(&viewer)?;
    let mut feeds = FEEDS.relock();
    let first = feeds.legacy.is_empty();
    if feeds.legacy.insert(viewer) && first {
        tell_demand(&feeds, true);
    }
    Ok(())
}

/// The viewer's window reloaded or closed, or its page's connection ended.
pub fn forget(viewer: &Viewer) {
    super::room_feeds::forget(viewer);
    let mut feeds = FEEDS.relock();
    feeds.viewers.remove(viewer);
    if feeds.legacy.remove(viewer) && feeds.legacy.is_empty() {
        tell_demand(&feeds, false);
    }
}

fn tell_demand(feeds: &Feeds, active: bool) {
    if let Some(main) = &feeds.main {
        main.send("routines.itemsLegacyDemand", &json!({ "active": active }));
    }
}

/// The whole legacy `bots:state` to every legacy reader.
pub fn legacy_state(state: &Value) {
    let readers: Vec<Viewer> = FEEDS.relock().legacy.iter().cloned().collect();
    let mut paired = None;
    for viewer in readers {
        if matches!(viewer, Viewer::Page(_)) {
            let paired = paired.get_or_insert_with(|| without_legacy_peer_request(state));
            send(&viewer, BOTS_STATE, paired);
        } else {
            send(&viewer, BOTS_STATE, state);
        }
    }
}

/// The first requesting computer is named only on the bot's own desktop (`ws-router.ts` `withoutLegacyPeerRequest`).
pub fn without_legacy_peer_request(state: &Value) -> Value {
    let mut state = state.clone();
    if let Some(bots) = state.get_mut("bots").and_then(Value::as_array_mut) {
        for bot in bots {
            if let Some(bot) = bot.as_object_mut() {
                bot.remove("legacyPeerRequest");
            }
        }
    }
    state
}

/// Never under `FEEDS`: a page's push takes the router's lock, which ends connections and so calls `forget`.
pub(super) fn send(viewer: &Viewer, channel: &str, data: &Value) {
    match viewer {
        Viewer::Window(window) => crate::pages::send(&[*window], channel, data),
        Viewer::Page(conn) => {
            if let Ok(text) = serde_json::to_vec(data) {
                momo_remote::web::router::deliver_connection(conn, channel, text);
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn reset_for_test() {
    *FEEDS.relock() = Feeds::default();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Events;

    fn owner() -> tokio::sync::mpsc::UnboundedReceiver<momo_base::wire::Frame> {
        let (events, keep, frames) = Events::capture();
        std::mem::forget(keep);
        crate::pages::attach(events);
        frames
    }

    fn pushes(
        frames: &mut tokio::sync::mpsc::UnboundedReceiver<momo_base::wire::Frame>,
    ) -> Vec<(i64, String, Value)> {
        let mut got = Vec::new();
        while let Ok(frame) = frames.try_recv() {
            let (head, bin) = frame.parts();
            let head: Value = serde_json::from_slice(head).unwrap();
            if head["event"] != "page.push" {
                continue;
            }
            let data = serde_json::from_slice(bin.unwrap()).unwrap();
            got.push((
                head["data"]["win"].as_i64().unwrap(),
                head["data"]["ch"].as_str().unwrap().to_owned(),
                data,
            ));
        }
        got
    }

    #[tokio::test]
    async fn a_change_racing_the_first_read_is_pushed_once_it_succeeds_and_only_to_that_source() {
        let _guard = crate::TEST_LOCK.lock().await;
        reset_for_test();
        let mut frames = owner();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let reading = tokio::spawn(read(Viewer::Window(7), None, async move {
            wait.await.unwrap();
            Ok(json!("seed"))
        }));
        tokio::task::yield_now().await;
        while FEEDS.relock().viewers.is_empty() {
            tokio::task::yield_now().await;
        }
        changed(None, false);
        changed(None, true);
        changed(Some("other-host"), false);
        assert!(pushes(&mut frames).is_empty());
        release.send(()).unwrap();
        assert_eq!(reading.await.unwrap().unwrap(), json!("seed"));
        assert_eq!(
            pushes(&mut frames),
            vec![(
                7,
                ITEMS_V2_CHANGED.to_owned(),
                json!({"device":null,"reseed":true})
            )]
        );
        // Subscribed now: a change is pushed at once; another source's is not.
        changed(None, false);
        changed(Some("other-host"), false);
        assert_eq!(
            pushes(&mut frames),
            vec![(
                7,
                ITEMS_V2_CHANGED.to_owned(),
                json!({"device":null,"reseed":false})
            )]
        );
        // A failed read subscribes nothing.
        let failed = read(Viewer::Window(8), None, async {
            Err(Fault::new("failed", "no"))
        })
        .await;
        assert!(failed.is_err());
        changed(None, false);
        assert_eq!(pushes(&mut frames).len(), 1);
        reset_for_test();
    }

    #[tokio::test]
    async fn a_newer_read_or_a_reload_supersedes_one_still_waiting() {
        let _guard = crate::TEST_LOCK.lock().await;
        reset_for_test();
        let mut frames = owner();
        let (stale_release, stale_wait) = tokio::sync::oneshot::channel::<()>();
        let older = tokio::spawn(read(Viewer::Window(3), None, async move {
            stale_wait.await.unwrap();
            Ok(json!("old seed"))
        }));
        while FEEDS.relock().viewers.is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            read(Viewer::Window(3), None, async { Ok(json!("new")) })
                .await
                .unwrap(),
            json!("new")
        );
        stale_release.send(()).unwrap();
        assert!(
            older
                .await
                .unwrap()
                .unwrap_err()
                .message
                .contains("superseded")
        );
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let pending = tokio::spawn(read(Viewer::Window(4), Some("h".into()), async move {
            wait.await.unwrap();
            Ok(json!("seed"))
        }));
        while !FEEDS.relock().viewers.contains_key(&Viewer::Window(4)) {
            tokio::task::yield_now().await;
        }
        forget(&Viewer::Window(4));
        release.send(()).unwrap();
        assert!(
            pending
                .await
                .unwrap()
                .unwrap_err()
                .message
                .contains("superseded")
        );
        changed(Some("h"), false);
        assert!(pushes(&mut frames).is_empty());
        reset_for_test();
    }

    #[tokio::test]
    async fn only_legacy_readers_hear_the_whole_state_and_main_hears_the_demand_change() {
        let _guard = crate::TEST_LOCK.lock().await;
        reset_for_test();
        let mut frames = owner();
        let (main, _keep, mut told) = Events::capture();
        FEEDS.relock().main = Some(main);
        legacy_read(Viewer::Window(1)).unwrap();
        legacy_read(Viewer::Window(2)).unwrap();
        read(Viewer::Window(3), None, async { Ok(json!("seed")) })
            .await
            .unwrap();
        // A page no router knows cannot subscribe.
        assert!(legacy_read(Viewer::Page("gone".into())).is_err());
        let state = json!({"bots":[{"id":"a","legacyPeerRequest":"Work laptop"}],"items":[]});
        legacy_state(&state);
        let mut got = pushes(&mut frames);
        got.sort_by_key(|(win, ..)| *win);
        assert_eq!(
            got,
            vec![
                (1, BOTS_STATE.to_owned(), state.clone()),
                (2, BOTS_STATE.to_owned(), state.clone())
            ]
        );
        assert_eq!(
            without_legacy_peer_request(&state),
            json!({"bots":[{"id":"a"}],"items":[]})
        );
        forget(&Viewer::Window(2));
        forget(&Viewer::Window(1));
        forget(&Viewer::Window(1));
        let mut demand = Vec::new();
        while let Ok(frame) = told.try_recv() {
            let head: Value = serde_json::from_slice(frame.parts().0).unwrap();
            assert_eq!(head["event"], "routines.itemsLegacyDemand");
            demand.push(head["data"]["active"].clone());
        }
        assert_eq!(demand, vec![json!(true), json!(false)]);
        reset_for_test();
    }
}
