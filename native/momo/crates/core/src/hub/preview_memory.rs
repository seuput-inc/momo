//! Preview Memory Saver. After Orca's browser-page-idle-episode, urgent-discard and
//! discard-protection rules (stablyai/orca d75eb51c, MIT). The browser reads live facts
//! and performs the effects. Main retains the opaque checkpoint across core restarts.
use super::{Kind, Outcome, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) const KIND: Kind = Kind {
    name: "previewMemory",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, raw| match method {
        "step" => Outcome::Now(params::<Step>(raw).map(Step::run)),
        "protection" => Outcome::Now(params::<Value>(raw).map(|facts| json!(protection(&facts)))),
        "wakeForCommand" => {
            Outcome::Now(params::<String>(raw).map(|action| json!(wake_for_command(&action))))
        }
        _ => Outcome::fault(
            "unknown_method",
            format!("Unknown Preview Memory Saver method: {method}"),
        ),
    },
};

fn wake_for_command(action: &str) -> bool {
    !matches!(
        action,
        "selectTab"
            | "closeTab"
            | "newTab"
            | "layout"
            | "agentStop"
            | "showVisual"
            | "openVisual"
            | "restoreVisuals"
            | "authAnswer"
    )
}

/// First matching protection wins. The isolated page read and Web Audio probe can be absent.
fn protection(facts: &Value) -> Option<&'static str> {
    for key in ["gone", "held", "debugger", "devtools", "loading"] {
        match facts[key].as_bool() {
            Some(true) => return Some(key),
            None => return Some("observer"),
            _ => {}
        }
    }
    let page = &facts["page"];
    let (Some(frames), Some(edited), Some(pip), Some(pdf), Some(audible)) = (
        page["frames"].as_bool(),
        page["edited"].as_bool(),
        page["pictureInPicture"].as_bool(),
        page["pdf"].as_bool(),
        page["audible"].as_bool(),
    ) else {
        return Some("observer");
    };
    let Some(post) = facts["post"].as_bool() else {
        return Some("observer");
    };
    let web = facts["url"]
        .as_str()
        .and_then(|url| url.split_once(':'))
        .is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        });
    let proactive = facts["proactive"] != false;
    [
        (frames, "frames"),
        (edited, "edits"),
        (post, "post"),
        (pip, "picture-in-picture"),
        (pdf, "pdf"),
        (audible || facts["webAudio"] != false, "audio"),
        (facts["capturing"] != false, "capture"),
        (!web, "url"),
        (
            proactive && facts["backgroundActivity"] != false,
            "background-activity",
        ),
        (
            proactive && facts["notifications"] != false,
            "notifications",
        ),
    ]
    .into_iter()
    .find_map(|(keep, reason)| keep.then_some(reason))
}

const MAX_PENDING: usize = 4;
const URGENT_MS: i64 = 600_000;

#[derive(Default, Deserialize, Serialize)]
struct State {
    slept: i64,
    suspend: Option<i64>,
    // Stable registration order breaks ties between pages hidden at the same instant.
    pages: Vec<Episode>,
    pending: BTreeMap<u64, bool>,
    sequence: u64,
}

#[derive(Default, Deserialize, Serialize)]
struct Episode {
    id: String,
    hidden: Option<i64>,
    revisits: u8,
    attempt: Option<u64>,
    refused_urgent: bool,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Event {
    Shown { id: String, visible: bool },
    Closed { id: String },
    Suspend,
    Resume,
    Settled { ticket: u64, freed: bool },
}

#[derive(Deserialize)]
struct Change {
    wall: i64,
    #[serde(flatten)]
    event: Event,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    state: Option<State>,
    wall: i64,
    enabled: bool,
    idle_ms: i64,
    changes: Vec<Change>,
    trigger: Option<String>,
}

impl State {
    fn oldest(&self, urgent: bool) -> Option<(usize, i64)> {
        self.pages
            .iter()
            .enumerate()
            .filter_map(|(i, page)| {
                let hidden = page.hidden?;
                (page.attempt.is_none() && page.revisits <= 15 && !(urgent && page.refused_urgent))
                    .then_some((i, hidden))
            })
            .min_by_key(|(_, hidden)| *hidden)
    }

    fn shown(&mut self, id: String, visible: bool, now: i64) {
        let hidden = (!visible).then_some(now);
        let mut next = Episode {
            id,
            hidden,
            ..Default::default()
        };
        if let Some(page) = self.pages.iter_mut().find(|page| page.id == next.id) {
            if page.hidden.is_some() == hidden.is_some() {
                return;
            }
            next.revisits = page.revisits.saturating_add(u8::from(visible));
            *page = next;
        } else {
            self.pages.push(next);
        }
    }

    fn now(&self, wall: i64) -> i64 {
        self.suspend.unwrap_or(wall) - self.slept
    }

    fn apply(&mut self, Change { wall, event }: Change) {
        match event {
            Event::Suspend => {
                self.suspend.get_or_insert(wall);
            }
            Event::Resume => {
                if let Some(since) = self.suspend.take() {
                    self.slept += wall - since;
                }
            }
            Event::Shown { id, visible } => self.shown(id, visible, self.now(wall)),
            Event::Closed { id } => self.pages.retain(|page| page.id != id),
            Event::Settled { ticket, freed } => {
                if self.pending.remove(&ticket) == Some(true)
                    && !freed
                    && let Some(page) = self
                        .pages
                        .iter_mut()
                        .find(|page| page.attempt == Some(ticket))
                {
                    page.attempt = None;
                    page.refused_urgent = true;
                }
            }
        }
    }

    fn dispatch(&mut self, now: i64, wait: i64, urgent: bool) -> Vec<Value> {
        let mut frees = Vec::new();
        while self.pending.len() < MAX_PENDING {
            let Some((i, hidden)) = self.oldest(urgent) else {
                break;
            };
            if hidden + wait > now {
                break;
            }
            self.sequence += 1;
            let ticket = self.sequence;
            let page = &mut self.pages[i];
            page.attempt = Some(ticket);
            self.pending.insert(ticket, urgent);
            frees.push(json!({ "id":page.id, "ticket":ticket, "urgent":urgent }));
            if urgent {
                break;
            }
        }
        frees
    }
}

impl Step {
    fn run(self) -> Value {
        let mut state = self.state.unwrap_or_default();
        for change in self.changes {
            state.apply(change);
        }
        let now = state.now(self.wall);
        let active = self.enabled && state.suspend.is_none();
        let frees = match self.trigger.as_deref() {
            Some("timer") if active => state.dispatch(now, self.idle_ms, false),
            Some("critical") if active && state.pending.is_empty() => {
                state.dispatch(now, URGENT_MS, true)
            }
            _ => Vec::new(),
        };
        let delay = if active && state.pending.len() < MAX_PENDING {
            state
                .oldest(false)
                .map(|(_, hidden)| (hidden + self.idle_ms - now).max(0))
        } else {
            None
        };
        json!({ "state": state, "frees": frees, "delay": delay })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from the TypeScript saver at 6ff141ab, with a manual clock and deferred frees.
    /// Round-trip the checkpoint at every step just as the browser client does.
    #[test]
    fn original_deadlines_and_frees() {
        let mut state = Value::Null;
        for line in include_str!("preview_memory_cases.jsonl").lines() {
            let mut row: Value = serde_json::from_str(line).unwrap();
            if row["scenario"].is_string() {
                state = Value::Null;
            }
            let mut input = row["input"].take();
            input["state"] = state;
            let mut plan = serde_json::from_value::<Step>(input).unwrap().run();
            state = plan.as_object_mut().unwrap().remove("state").unwrap();
            assert_eq!(plan, row["expected"], "{line}");
        }
    }

    #[test]
    fn a_sixteenth_return_protects_the_page() {
        let mut state = State::default();
        for (id, returns) in [("fifteen", 15), ("sixteen", 16)] {
            state.shown(id.into(), false, 0);
            for _ in 0..returns {
                state.shown(id.into(), true, 0);
                state.shown(id.into(), false, 0);
            }
        }
        assert_eq!(
            state.dispatch(1, 1, false),
            [json!({"id":"fifteen", "ticket":1, "urgent":false})]
        );
    }

    #[test]
    fn protections_at_the_browser_boundary() {
        let clean = json!({
            "gone": false, "held": false, "debugger": false, "devtools": false, "loading": false,
            "page": {"frames":false, "edited":false, "pictureInPicture":false, "pdf":false, "audible":false},
            "post": false, "capturing": false, "url": "https://example.test",
            "backgroundActivity": false, "notifications": false, "proactive": true, "webAudio": false
        });
        assert_eq!(protection(&clean), None);
        for (field, value, reason) in [
            ("/url", json!("HTTP://localhost"), None),
            ("/url", json!(""), Some("url")),
            ("/url", json!("omp-visual://v1-abc"), Some("url")),
            ("/gone", json!(true), Some("gone")),
            ("/loading", json!(true), Some("loading")),
            ("/held", json!(true), Some("held")),
            ("/debugger", json!(true), Some("debugger")),
            ("/devtools", json!(true), Some("devtools")),
            ("/page", Value::Null, Some("observer")),
            ("/page/pdf", Value::Null, Some("observer")),
            ("/webAudio", Value::Null, Some("audio")),
            ("/post", Value::Null, Some("observer")),
            ("/page/frames", json!(true), Some("frames")),
            ("/page/edited", json!(true), Some("edits")),
            ("/post", json!(true), Some("post")),
            (
                "/page/pictureInPicture",
                json!(true),
                Some("picture-in-picture"),
            ),
            ("/page/pdf", json!(true), Some("pdf")),
            ("/page/audible", json!(true), Some("audio")),
            ("/capturing", json!(true), Some("capture")),
            (
                "/backgroundActivity",
                json!(true),
                Some("background-activity"),
            ),
            ("/notifications", json!(true), Some("notifications")),
        ] {
            let mut read = clean.clone();
            *read.pointer_mut(field).unwrap() = value;
            for proactive in [true, false] {
                read["proactive"] = json!(proactive);
                let expected =
                    if !proactive && matches!(field, "/backgroundActivity" | "/notifications") {
                        None
                    } else {
                        reason
                    };
                assert_eq!(protection(&read), expected, "{field}");
            }
        }
    }

    #[test]
    fn commands_that_use_the_page_wake_it() {
        for action in [
            "layout",
            "selectTab",
            "closeTab",
            "newTab",
            "agentStop",
            "showVisual",
            "openVisual",
            "restoreVisuals",
            "authAnswer",
        ] {
            assert!(!wake_for_command(action));
        }
        assert!(wake_for_command("load"));
    }
}
