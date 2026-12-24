//! What a bot group's members are doing right now, for the pages that show the room (`bots:roomLive`; control-tools.md
//! › Bots, items and rooms › Groups and rooms).
//!
//! A member answers in a tab of its own that no page has to show, so the room reads that tab's events here: whether it
//! thinks, runs a tool (its name) or writes, and the text of the message it writes. `bind` names the tab of a turn,
//! `release` ends it. A page asks for one room at a time (`bots:command roomWatch {id}`) and hears the whole of every
//! working member first (`reset`), then only what each change added: `at` is where `text` starts, in UTF-16 units of
//! the text so far, so a page that missed one asks again. Changes go out `FLUSH_MS` apart. Everything is on one lock
//! and nothing is kept: a relaunch binds the turns still running again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use momo_base::relock::Relock;
use serde_json::{Value, json};

use super::item_feeds::{self, Viewer};

pub const ROOM_LIVE: &str = "bots:roomLive";
/// Changes of a room are pushed this far apart: the eye reads it as steady, a fast model does not flood a phone.
const FLUSH_MS: u64 = 80;
/// The message's text a page is shown while it is written; its end is the post.
const TEXT_MAX: usize = 20_000;

/// One working member.
#[derive(Debug, Default)]
struct Live {
    tab: String,
    room: String,
    bot: String,
    /// `thinking`, `tool` or `writing`.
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
    watching: HashMap<Viewer, String>,
    flushing: bool,
}

static FEEDS: LazyLock<Mutex<Feeds>> = LazyLock::new(Mutex::default);
/// Members bound: a tab's events are looked at only while there is one.
static BOUND: AtomicUsize = AtomicUsize::new(0);

impl Feeds {
    fn watchers(&self, room: &str) -> Vec<Viewer> {
        let watching = self.watching.iter().filter(|(_, watched)| *watched == room);
        watching.map(|(viewer, _)| viewer.clone()).collect()
    }

    /// The changes since the last flush, by room, with who hears them. A room nobody shows is caught up silently.
    fn take(&mut self) -> Vec<(Vec<Viewer>, Value)> {
        let mut rooms: Vec<(String, Vec<Value>)> = Vec::new();
        for live in self.lives.iter_mut().filter(|live| live.changed) {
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
            .map(|(room, rows)| (self.watchers(&room), json!({ "room": room, "live": rows })))
            .filter(|(viewers, _)| !viewers.is_empty())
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
fn push(out: Vec<(Vec<Viewer>, Value)>) {
    for (viewers, data) in out {
        for viewer in viewers {
            item_feeds::send(&viewer, ROOM_LIVE, &data);
        }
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

/// `bot` answers `room` in `tab` now. Bound again to the same tab it goes on; to another it starts over.
pub fn bind(tab: &str, room: &str, bot: &str) {
    let due = {
        let mut feeds = FEEDS.relock();
        let known = feeds
            .lives
            .iter_mut()
            .find(|live| live.room == room && live.bot == bot);
        match known {
            Some(live) if live.tab == tab => return,
            Some(live) => {
                live.start_text();
                tab.clone_into(&mut live.tab);
                live.changed = true;
            }
            None => feeds.lives.push(Live {
                tab: tab.to_owned(),
                room: room.to_owned(),
                bot: bot.to_owned(),
                phase: "thinking",
                changed: true,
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
            .map(|(room, bot)| {
                (
                    feeds.watchers(&room),
                    json!({ "room": room, "ended": [bot] }),
                )
            })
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

/// `viewer` shows `room` now (None: none), and hears every working member of it whole.
pub fn watch(viewer: Viewer, room: Option<&str>) {
    let whole = {
        let mut feeds = FEEDS.relock();
        let Some(room) = room else {
            feeds.watching.remove(&viewer);
            return;
        };
        feeds.watching.insert(viewer.clone(), room.to_owned());
        let of_room = feeds.lives.iter().filter(|live| live.room == room);
        // The whole text already holds what the next flush adds: its `at` starts inside it.
        let rows: Vec<Value> = of_room.map(|live| live.row(true)).collect();
        json!({ "room": room, "reset": true, "live": rows })
    };
    item_feeds::send(&viewer, ROOM_LIVE, &whole);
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
            assert_eq!(out[0].0.as_slice(), std::slice::from_ref(&page));
            shown = held(&shown, &out[0].1["live"][0]);
        }
        assert_eq!(shown, "안녕 👋 all");
        assert!(feeds.take().is_empty(), "nothing changed");
        // A page that opens the room between two flushes reads the whole; the next push starts inside it.
        feeds.lives[0].observe(&delta("!"));
        let whole = held("", &feeds.lives[0].row(true));
        assert_eq!(whole, "안녕 👋 all!");
        assert_eq!(held(&whole, &feeds.take()[0].1["live"][0]), whole);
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
}
