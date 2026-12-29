//! One request on the room's host, after all members have finished answering.
//! Only journaled posts enter the model. A viewer can neither supply a prompt nor force a refresh.
use super::{FEEDS, Feeds, push};
use crate::agentctl::journal::rooms::RoomRecord;
use crate::agentctl::service::AgentControl;
use crate::sidecar::single_shot;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use tokio::sync::watch;

pub(super) struct Suggestion {
    seq: u64,
    cancel: watch::Sender<bool>,
    candidates: Vec<String>,
}

impl Drop for Suggestion {
    fn drop(&mut self) {
        self.cancel.send_replace(true);
    }
}

impl Suggestion {
    pub(super) fn frame(&self) -> Value {
        json!({"seq": self.seq, "candidates": self.candidates})
    }
}

impl Feeds {
    fn reserve(&mut self, room: &RoomRecord, enabled: bool) -> Option<watch::Receiver<bool>> {
        if !enabled
            || self.out(&room.id, Value::Null).is_none()
            || self
                .suggestions
                .get(&room.id)
                .is_some_and(|s| s.seq == room.last_seq)
            || room
                .messages
                .last()
                .is_none_or(|m| m.author == "owner" || m.text.trim().is_empty())
            || room.open_turns(None).next().is_some()
        {
            return None;
        }
        let (cancel, token) = watch::channel(false);
        self.suggestions.insert(
            room.id.clone(),
            Suggestion {
                seq: room.last_seq,
                cancel,
                candidates: Vec::new(),
            },
        );
        Some(token)
    }
}

pub fn refresh(control: &AgentControl) {
    {
        let feeds = FEEDS.relock();
        if feeds.suggestions.is_empty() && feeds.watching.is_empty() && feeds.links.is_empty() {
            return;
        }
    }
    let Some(profile) = control.bots().profile().map(std::path::Path::to_owned) else {
        return;
    };
    let prefs = profile.join("prefs.json");
    let enabled = prefs
        .to_str()
        .and_then(|p| crate::prefs::get(p, "nextPromptSuggestions").ok())
        .is_some_and(|v| v != Some(Value::Bool(false)));
    let mut starts = Vec::new();
    let mut changes = Vec::new();
    {
        let rooms = control.rooms();
        let mut feeds = FEEDS.relock();
        if !enabled {
            for id in std::mem::take(&mut feeds.suggestions).into_keys() {
                changes.extend(feeds.out(&id, json!({"room":id,"suggestion":null})));
            }
        }
        feeds
            .suggestions
            .retain(|id, s| rooms.find(id).is_some_and(|r| r.last_seq == s.seq));
        for room in rooms.all() {
            if let Some(cancel) = feeds.reserve(room, enabled) {
                starts.push((room.clone(), cancel));
            }
        }
    }
    push(changes);
    for (room, cancel) in starts {
        let profile = profile.clone();
        let control = control.clone();
        tokio::spawn(async move {
            let candidates =
                single_shot::room_suggestions(&control, &profile, &room, cancel.clone())
                    .await
                    .unwrap_or_default();
            let out = {
                let mut feeds = FEEDS.relock();
                if *cancel.borrow() {
                    return;
                }
                let Some(s) = feeds.suggestions.get_mut(&room.id) else {
                    return;
                };
                s.candidates = candidates;
                let data = json!({"room": room.id, "suggestion":s.frame()});
                feeds.out(&room.id, data)
            };
            if let Some(out) = out {
                push(vec![out]);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agentctl::journal::rooms::{RoomMessage, RoomTurn};
    use crate::routines::item_feeds::Viewer;

    #[test]
    fn a_finished_room_asks_once_for_two_windows_a_phone_and_a_link() {
        let mut feeds = Feeds::default();
        let mut room = RoomRecord {
            id: "r".into(),
            members: vec!["a".into(), "b".into()],
            ..Default::default()
        };
        room.post(RoomMessage {
            author: "owner".into(),
            text: "Plan?".into(),
            turns: vec![RoomTurn {
                bot: "b".into(),
                state: "asked".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        room.post(RoomMessage {
            author: "a".into(),
            text: "First".into(),
            ..Default::default()
        });
        assert!(feeds.reserve(&room, true).is_none());
        for viewer in [
            Viewer::Window(1),
            Viewer::Window(2),
            Viewer::Page("phone".into()),
        ] {
            feeds.watching.insert(viewer, room.id.clone());
        }
        feeds.links.insert((1, room.id.clone()), (1, true));
        assert!(feeds.reserve(&room, true).is_none());
        room.open_turns_mut(None).next().unwrap().state = "replied".into();
        room.post(RoomMessage {
            author: "b".into(),
            text: "Done.".into(),
            ..Default::default()
        });
        assert!(feeds.reserve(&room, false).is_none());
        let mut calls = 0;
        for _ in 0..4 {
            if feeds.reserve(&room, true).is_some() {
                calls += 1;
                feeds.suggestions.get_mut("r").unwrap().candidates =
                    vec!["Check edge cases".into()];
            }
        }
        assert_eq!(calls, 1);
        assert_eq!(
            feeds.whole("r")["suggestion"],
            json!({"seq":3,"candidates":["Check edge cases"]})
        );
        let next = RoomMessage {
            author: "b".into(),
            text: "Another.".into(),
            ..Default::default()
        };
        room.post(next.clone());
        let cancel = feeds.reserve(&room, true).unwrap();
        room.post(next);
        assert!(feeds.reserve(&room, true).is_some());
        assert!(*cancel.borrow());
    }
}
