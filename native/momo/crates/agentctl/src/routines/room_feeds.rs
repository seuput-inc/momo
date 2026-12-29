//! What a bot group's members are doing right now, for the pages that show the room (`bots:roomLive`; control-tools.md
//! › Bots, items and rooms › Groups and rooms).
//!
//! A member answers in a tab of its own that no page has to show, so the room reads that tab's events here: whether it
//! thinks, runs a tool (its name) or writes, and the text of the message it writes. `bind` names the tab of a turn,
//! `release` ends it. A page asks for one room at a time (`bots:command roomWatch {id}`) and hears the whole of every
//! working member first (`reset`), then only what each change added: `at` is where `text` starts, in UTF-16 units of
//! the text so far, so a page that missed one asks again. Changes go out `FLUSH_MS` apart. Everything is on one lock
//! and nothing is kept: a relaunch binds the turns still running again.
//!
//! A paired computer's group (`roomWatch {id, device}`) runs there. This computer asks its host for the room
//! ([`watch_request`]), which pushes the same changes over that link (`host.bots.roomLive`, [`watch_link`]), and hands
//! them on to the pages that show it ([`relay`]). It asks again for each page that opens the room (every `reset` holds
//! the whole) and as the link comes back, and ends the watch once a change finds no page left. The requests are
//! numbered, since a link may run two of them out of order.

mod suggestions;
pub use suggestions::refresh;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use momo_base::relock::Relock;
use serde_json::{Value, json};

use super::item_feeds::{self, Viewer};
use momo_remote::remote::devices::{self, notices::ROOM_LIVE_EVENT};

pub const ROOM_LIVE: &str = "bots:roomLive";
/// Changes of a room are pushed this far apart: the eye reads it as steady, a fast model does not flood a phone.
const FLUSH_MS: u64 = 80;
/// The message's text a page is shown while it is written; its end is the post.
const TEXT_MAX: usize = 20_000;
/// Rooms one paired computer watches here at once.
const LINK_ROOMS_MAX: usize = 64;

/// One working member.
#[derive(Debug, Default)]
struct Live {
    tab: String,
    room: String,
    bot: String,
    /// Empty while bound for delivery but no turn runs, else `thinking`, `tool` or `writing`.
    phase: &'static str,
    tool: Option<String>,
    text: String,
    /// `text` in UTF-16 units, and how much of it (in both units) the pages have.
    units: usize,
    sent: usize,
    sent_units: usize,
    changed: bool,
}

impl Live {
    fn think(&mut self) {
        if self.phase != "thinking" {
            self.phase = "thinking";
            self.tool = None;
            self.changed = true;
        }
    }

    fn start_text(&mut self) {
        if !self.text.is_empty() {
            self.text.clear();
            (self.units, self.sent, self.sent_units) = (0, 0, 0);
            self.changed = true;
        }
    }

    fn write(&mut self, delta: &str) {
        if delta.is_empty() || self.units >= TEXT_MAX {
            return;
        }
        self.phase = "writing";
        self.tool = None;
        self.text.push_str(delta);
        self.units += delta.encode_utf16().count();
        self.changed = true;
    }

    /// One event of the member's tab.
    fn observe(&mut self, event: &Value) {
        match event["type"].as_str() {
            Some("agent_start") => self.think(),
            // A tool completion or buffered delta can arrive after Stop. Only a new turn
            // (or binding an already running tab) should make the member active again.
            _ if self.phase.is_empty() => {}
            Some("agent_end") => {
                self.start_text();
                self.tool = None;
                self.phase = "";
                self.changed = true;
            }
            Some("message_start") if event["message"]["role"] == "assistant" => {
                self.start_text();
                self.think();
            }
            Some("message_update") => {
                let update = &event["assistantMessageEvent"];
                match update["type"].as_str() {
                    Some("text_delta") => self.write(update["delta"].as_str().unwrap_or("")),
                    Some("thinking_start" | "thinking_delta") => self.think(),
                    _ => {}
                }
            }
            Some("tool_execution_start") => {
                self.phase = "tool";
                self.tool = event["toolName"].as_str().map(str::to_owned);
                self.changed = true;
            }
            Some("tool_execution_end") => self.think(),
            _ => {}
        }
    }

    fn row(&self, whole: bool) -> Value {
        let (from, at) = if whole {
            (0, 0)
        } else {
            (self.sent, self.sent_units)
        };
        let mut row = json!({
            "bot": self.bot, "tabId": self.tab, "phase": self.phase, "at": at, "text": &self.text[from..],
        });
        if let Some(tool) = &self.tool {
            row["tool"] = json!(tool);
        }
        row
    }
}

#[derive(Default)]
struct Feeds {
    lives: Vec<Live>,
    suggestions: HashMap<String, suggestions::Suggestion>,
    /// The room each page shows, a paired computer's by its [`key`].
    watching: HashMap<Viewer, String>,
    /// The rooms each paired computer's link asked about: the newest request's number, and whether it watches.
    links: HashMap<(u64, String), (u64, bool)>,
    flushing: bool,
}

/// A change and who hears it.
struct Out {
    pages: Vec<Viewer>,
    links: Vec<u64>,
    data: Value,
}

/// The room `id` of the paired computer `device`: never the id of a room here.
fn key(device: &str, id: &str) -> String {
    format!("{device}\0{id}")
}

static FEEDS: LazyLock<Mutex<Feeds>> = LazyLock::new(Mutex::default);
/// Members bound: a tab's events are looked at only while there is one.
static BOUND: AtomicUsize = AtomicUsize::new(0);

impl Feeds {
    fn watchers(&self, room: &str) -> Vec<Viewer> {
        let watching = self.watching.iter().filter(|(_, watched)| *watched == room);
        watching.map(|(viewer, _)| viewer.clone()).collect()
    }

    fn out(&self, room: &str, data: Value) -> Option<Out> {
        let links = self.links.iter();
        let links = links.filter(|((_, watched), (_, on))| *on && watched == room);
        let out = Out {
            pages: self.watchers(room),
            links: links.map(|((link, _), _)| *link).collect(),
            data,
        };
        (!out.pages.is_empty() || !out.links.is_empty()).then_some(out)
    }

    /// Every working member of `room`, whole. It already holds what the next flush adds: its `at` starts inside it.
    fn whole(&self, room: &str) -> Value {
        let of_room = self
            .lives
            .iter()
            .filter(|live| live.room == room && !live.phase.is_empty());
        let rows: Vec<Value> = of_room.map(|live| live.row(true)).collect();
        let mut data = json!({ "room": room, "reset": true, "live": rows });
        if let Some(s) = self.suggestions.get(room) {
            data["suggestion"] = s.frame();
        }
        data
    }

    /// The changes since the last flush, by room, with who hears them. A room nobody shows is caught up silently.
    fn take(&mut self) -> Vec<Out> {
        let mut rooms: Vec<(String, Vec<Value>)> = Vec::new();
        let mut ended = Vec::new();
        for live in self.lives.iter_mut().filter(|live| live.changed) {
            if live.phase.is_empty() {
                live.changed = false;
                ended.push((live.room.clone(), live.bot.clone()));
                continue;
            }
            let row = live.row(false);
            live.changed = false;
            (live.sent, live.sent_units) = (live.text.len(), live.units);
            match rooms.iter_mut().find(|(room, _)| *room == live.room) {
                Some((_, rows)) => rows.push(row),
                None => rooms.push((live.room.clone(), vec![row])),
            }
        }
        rooms
            .into_iter()
            .filter_map(|(room, rows)| self.out(&room, json!({ "room": room, "live": rows })))
            .chain(
                ended
                    .into_iter()
                    .filter_map(|(room, bot)| self.out(&room, json!({"room":room,"ended":[bot]}))),
            )
            .collect()
    }

    /// Whether this change must start the flush.
    fn flush_due(&mut self) -> bool {
        let due = !self.flushing && self.lives.iter().any(|live| live.changed);
        self.flushing |= due;
        due
    }
}

/// Never under `FEEDS` (`item_feeds::send`).
fn push(out: Vec<Out>) {
    let mut gone = Vec::new();
    for Out { pages, links, data } in out {
        for page in pages {
            item_feeds::send(&page, ROOM_LIVE, &data);
        }
        for link in links {
            if !devices::announce_link(link, ROOM_LIVE_EVENT, &data) {
                gone.push(link);
            }
        }
    }
    if !gone.is_empty() {
        let mut feeds = FEEDS.relock();
        feeds.links.retain(|(link, _), _| !gone.contains(link));
    }
}

fn flush() {
    let out = {
        let mut feeds = FEEDS.relock();
        feeds.flushing = false;
        feeds.take()
    };
    push(out);
}

fn flush_soon() {
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async {
            tokio::time::sleep(Duration::from_millis(FLUSH_MS)).await;
            flush();
        });
    } else {
        flush();
    }
}

/// Listen before sending so the first event cannot be missed. A restored turn can already be running.
pub fn bind(tab: &str, room: &str, bot: &str, running: bool) {
    let due = {
        let mut feeds = FEEDS.relock();
        let known = feeds
            .lives
            .iter_mut()
            .find(|live| live.room == room && live.bot == bot);
        match known {
            Some(live) if live.tab == tab => {
                if !running || !live.phase.is_empty() {
                    return;
                }
                live.think();
            }
            Some(live) => {
                live.start_text();
                tab.clone_into(&mut live.tab);
                live.tool = None;
                live.phase = if running { "thinking" } else { "" };
                live.changed = true;
            }
            None => feeds.lives.push(Live {
                tab: tab.to_owned(),
                room: room.to_owned(),
                bot: bot.to_owned(),
                phase: if running { "thinking" } else { "" },
                changed: running,
                ..Live::default()
            }),
        }
        BOUND.store(feeds.lives.len(), Ordering::Relaxed);
        feeds.flush_due()
    };
    if due {
        flush_soon();
    }
}

/// The turn of `bot` in `room` ended (None: every room's, every bot's).
pub fn release(room: Option<&str>, bot: Option<&str>) {
    let out = {
        let mut guard = FEEDS.relock();
        let feeds = &mut *guard;
        let mut gone = Vec::new();
        feeds.lives.retain(|live| {
            let ends =
                room.is_none_or(|room| live.room == room) && bot.is_none_or(|bot| live.bot == bot);
            if ends {
                gone.push((live.room.clone(), live.bot.clone()));
            }
            !ends
        });
        BOUND.store(feeds.lives.len(), Ordering::Relaxed);
        gone.into_iter()
            .filter_map(|(room, bot)| feeds.out(&room, json!({ "room": room, "ended": [bot] })))
            .collect()
    };
    push(out);
}

/// The events the pool sends of `tab`.
pub fn observe(tab: &str, events: &[Value]) {
    if BOUND.load(Ordering::Relaxed) == 0 {
        return;
    }
    let due = {
        let mut feeds = FEEDS.relock();
        for live in feeds.lives.iter_mut().filter(|live| live.tab == tab) {
            for event in events {
                live.observe(event);
            }
        }
        feeds.flush_due()
    };
    if due {
        flush_soon();
    }
}

/// `viewer` shows `room` now (None: none), and hears every working member of it whole. A room of the paired computer
/// `device` is told by its host once it is asked ([`watch_request`]).
pub fn watch(viewer: Viewer, device: Option<&str>, room: Option<&str>) {
    let whole = {
        let mut feeds = FEEDS.relock();
        let Some(room) = room else {
            feeds.watching.remove(&viewer);
            return;
        };
        if let Some(device) = device {
            feeds.watching.insert(viewer, key(device, room));
            return;
        }
        feeds.watching.insert(viewer.clone(), room.to_owned());
        feeds.whole(room)
    };
    item_feeds::send(&viewer, ROOM_LIVE, &whole);
}

/// What asks a paired host for its room `id` (`host.bots.command`), or ends that.
pub fn watch_request(id: &str, on: bool) -> Value {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    json!({ "action": "roomWatch", "id": id, "on": on, "number": number })
}

/// A paired computer's [`watch_request`] on its `link`: the room whole now, then each change. False: not one.
pub fn watch_link(link: u64, request: &Value) -> bool {
    let (Some(room), Some(on), Some(number)) = (
        request["id"]
            .as_str()
            .filter(|id| (1..=200).contains(&id.len())),
        request["on"].as_bool(),
        request["number"].as_u64(),
    ) else {
        return false;
    };
    let whole = {
        let mut feeds = FEEDS.relock();
        let at = (link, room.to_owned());
        if feeds
            .links
            .get(&at)
            .is_some_and(|(newest, _)| *newest > number)
        {
            return true;
        }
        let of_link = feeds.links.keys().filter(|(own, _)| *own == link);
        if of_link.count() >= LINK_ROOMS_MAX && !feeds.links.contains_key(&at) {
            // The ones it left are kept only for their number.
            feeds.links.retain(|(own, _), (_, on)| *own != link || *on);
        }
        feeds.links.insert(at, (number, on));
        on.then(|| feeds.whole(room))
    };
    if let Some(data) = whole {
        push(vec![Out {
            pages: Vec::new(),
            links: vec![link],
            data,
        }]);
    }
    true
}

/// A change of a room of the paired host `device`, for the pages that show it. False: none does.
pub fn relay(device: &str, data: &Value) -> bool {
    let pages = FEEDS
        .relock()
        .watchers(&key(device, data["room"].as_str().unwrap_or("")));
    let mut data = data.clone();
    data["device"] = json!(device);
    let shown = !pages.is_empty();
    push(vec![Out {
        pages,
        links: Vec::new(),
        data,
    }]);
    shown
}

/// The rooms of the paired host `device` that pages show, each once.
pub fn watched_on(device: &str) -> Vec<String> {
    let feeds = FEEDS.relock();
    let prefix = key(device, "");
    let mut rooms: Vec<String> = feeds
        .watching
        .values()
        .filter_map(|room| Some(room.strip_prefix(&prefix)?.to_owned()))
        .collect();
    rooms.sort_unstable();
    rooms.dedup();
    rooms
}

/// The link to the paired host `device` ended: what its members do is not known any more.
pub fn host_gone(device: &str) {
    for room in watched_on(device) {
        relay(device, &json!({ "room": room, "reset": true, "live": [] }));
    }
}

/// The viewer's window reloaded or closed, or its page's connection ended.
pub fn forget(viewer: &Viewer) {
    FEEDS.relock().watching.remove(viewer);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn live() -> Live {
        Live {
            tab: "t1".into(),
            room: "r1".into(),
            bot: "b1".into(),
            phase: "thinking",
            ..Live::default()
        }
    }

    fn delta(text: &str) -> Value {
        json!({ "type": "message_update", "assistantMessageEvent": { "type": "text_delta", "delta": text } })
    }

    /// What a page holds after a row, by the rule the renderer follows.
    fn held(before: &str, row: &Value) -> String {
        let units: Vec<u16> = before.encode_utf16().collect();
        let at = row["at"].as_u64().unwrap() as usize;
        assert!(at <= units.len(), "the page missed a change");
        String::from_utf16(&units[..at]).unwrap() + row["text"].as_str().unwrap()
    }

    #[test]
    fn listening_for_a_question_is_not_a_turn_and_an_end_clears_it_before_the_post() {
        let member = Live {
            phase: "",
            ..live()
        };
        let mut feeds = Feeds {
            lives: vec![member],
            ..Feeds::default()
        };
        feeds.watching.insert(Viewer::Window(3), "r1".into());
        assert_eq!(feeds.whole("r1")["live"], json!([]));
        feeds.lives[0].observe(&json!({"type":"agent_start"}));
        assert_eq!(feeds.take()[0].data["live"][0]["phase"], "thinking");
        feeds.lives[0].observe(&delta("answer"));
        feeds.lives[0].observe(&json!({"type":"agent_end"}));
        feeds.lives[0].observe(&json!({"type":"tool_execution_end"}));
        feeds.lives[0].observe(&delta("late"));
        assert_eq!(feeds.take()[0].data["ended"], json!(["b1"]));
        assert_eq!(feeds.whole("r1")["live"], json!([]));
        assert!(feeds.take().is_empty());
        feeds.lives[0].observe(&json!({"type":"agent_start"}));
        let next = feeds.take();
        assert_eq!(next[0].data["live"][0]["phase"], "thinking");
        assert_eq!(next[0].data["live"][0]["text"], "");
    }

    #[test]
    fn a_member_shows_what_it_does_and_the_text_it_writes() {
        let mut member = live();
        member.observe(&json!({ "type": "tool_execution_start", "toolName": "read" }));
        assert_eq!(
            (member.phase, member.tool.as_deref()),
            ("tool", Some("read"))
        );
        member.observe(&json!({ "type": "tool_execution_end" }));
        assert_eq!((member.phase, member.tool.as_deref()), ("thinking", None));
        member.observe(&delta("안녕 👋"));
        assert_eq!((member.phase, member.units), ("writing", 5));
        // The next message of the turn starts over; the owner's own words are not the bot's.
        member.observe(&json!({ "type": "message_start", "message": { "role": "user" } }));
        assert_eq!(member.text, "안녕 👋");
        member.observe(&json!({ "type": "message_start", "message": { "role": "assistant" } }));
        assert_eq!((member.text.as_str(), member.units), ("", 0));
    }

    #[test]
    fn each_push_adds_to_the_text_the_page_has() {
        let page = Viewer::Window(7);
        let mut feeds = Feeds {
            lives: vec![live()],
            ..Feeds::default()
        };
        feeds.watching.insert(page.clone(), "r1".into());
        let mut shown = String::new();
        for text in ["안녕 ", "👋 a", "ll"] {
            feeds.lives[0].observe(&delta(text));
            assert!(feeds.flush_due());
            assert!(!feeds.flush_due(), "one flush at a time");
            feeds.flushing = false;
            let out = feeds.take();
            assert_eq!(out[0].pages.as_slice(), std::slice::from_ref(&page));
            shown = held(&shown, &out[0].data["live"][0]);
        }
        assert_eq!(shown, "안녕 👋 all");
        assert!(feeds.take().is_empty(), "nothing changed");
        // A page that opens the room between two flushes reads the whole; the next push starts inside it.
        feeds.lives[0].observe(&delta("!"));
        let whole = held("", &feeds.lives[0].row(true));
        assert_eq!(whole, "안녕 👋 all!");
        assert_eq!(held(&whole, &feeds.take()[0].data["live"][0]), whole);
    }

    #[test]
    fn a_room_nobody_shows_pushes_nothing_and_stays_whole() {
        let mut feeds = Feeds {
            lives: vec![live()],
            ..Feeds::default()
        };
        feeds.lives[0].observe(&delta("unseen"));
        assert!(feeds.take().is_empty());
        assert_eq!(feeds.lives[0].row(true)["text"], "unseen");
    }

    #[test]
    fn a_link_hears_the_rooms_it_watches_by_its_newest_request() {
        let ask = |on: bool| watch_request("link-room", on);
        let (first, off, again) = (ask(true), ask(false), ask(true));
        let watches = |link: u64| {
            let feeds = FEEDS.relock();
            let out = feeds.out("link-room", Value::Null);
            out.is_some_and(|out| out.links.contains(&link))
        };
        // No such link: the watch is dropped as the push finds none.
        assert!(watch_link(u64::MAX, &first));
        assert!(!watches(u64::MAX));
        let on = |number: &Value| {
            let at = (7, "link-room".to_owned());
            let number = number["number"].as_u64().unwrap();
            FEEDS.relock().links.insert(at, (number, true));
        };
        on(&again);
        // The request to end it, sent before, arrives late.
        assert!(watch_link(7, &off));
        assert!(watches(7));
        assert!(watch_link(7, &ask(false)));
        assert!(!watches(7));
        assert!(!watch_link(7, &json!({ "id": "link-room" })));
    }

    #[test]
    fn a_paired_hosts_room_is_no_room_of_this_computer() {
        let page = Viewer::Window(-990_001);
        watch(page.clone(), Some("mini"), Some("r9"));
        assert_eq!(watched_on("mini"), ["r9"]);
        assert!(watched_on("min").is_empty());
        assert!(FEEDS.relock().watchers("r9").is_empty());
        let change = json!({ "room": "r9", "live": [] });
        assert!(relay("mini", &change));
        assert!(!relay("desk", &change));
        forget(&page);
        assert!(!relay("mini", &change), "its host is told to stop");
    }
}
