//! What a peer sees of the host's sidebar layout, and how far its layout change reaches (was
//! `src/main/sidebar-layout.ts`): the layout is projected onto the projects and sessions the sender can see, and a
//! change it sends reorders only those visible slots. Hidden sessions (`agentHidden`) and other devices' entries stay
//! where the owning computer put them.
//!
//! Main sends what it sees (`Sight`: its project list and the sessions it lists, each already classed as a chat by the
//! page's classifier); the stored blob is read here, under the file's one lock when a change is applied.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{
    Applied, Change, EntryField, KEY, list_of, now_ms, parse_change, patch, read, strings,
};
use crate::server::Fault;

/// The Chats section's list in `sessionOrder` (`CHATS_ORDER_KEY`).
pub const CHATS: &str = "\u{0}chats";

/// One session main lists (`SessionInfo`'s fields the scope reads), `chat` as `isChatSession` classed it.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub path: String,
    pub id: String,
    pub cwd: String,
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub message_count: Option<f64>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub first_message: Option<String>,
}

impl Row {
    /// A session with nothing in it yet (no message, no title) is no row of the sidebar.
    fn has_content(&self) -> bool {
        let text = |value: &Option<String>| {
            value
                .as_deref()
                .is_some_and(|text| !text.trim_matches(js_space).is_empty())
        };
        self.message_count.is_some_and(|n| n != 0.0 && !n.is_nan())
            || text(&self.title)
            || text(&self.first_message)
    }
}

/// JavaScript's `trim`: Unicode white space and the byte-order mark.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// What main lists: its projects (`SidebarProjectsState`'s paths, removed folders and worktree map) and sessions.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Sight {
    pub projects: Vec<String>,
    pub removed: Vec<String>,
    pub worktrees: HashMap<String, String>,
    pub sessions: Vec<Row>,
}

/// The groups, session rows (each with its list) and session ids visible under one `Sight`.
pub struct Scope {
    groups: HashSet<String>,
    lists: HashMap<String, String>,
    ids: HashSet<String>,
}

/// Only the slots visible to the sender move: each visible slot of `current` takes the next of `order`, in turn, and
/// what `order` has left goes last.
fn reorder(current: &[String], order: &[String], visible: impl Fn(&str) -> bool) -> Vec<String> {
    let mut next = order.iter();
    let mut out = Vec::with_capacity(current.len().max(order.len()));
    for key in current {
        if !visible(key) {
            out.push(key.clone());
        } else if let Some(slot) = next.next() {
            out.push(slot.clone());
        }
    }
    out.extend(next.cloned());
    out
}

fn entries(prefs: &Map<String, Value>, field: &str, visible: impl Fn(&str) -> bool) -> Value {
    let shown = prefs
        .get(field)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter(|(key, _)| visible(key))
        .map(|(key, value)| (key.clone(), value.clone()));
    Value::Object(shown.collect())
}

impl Scope {
    /// The scope of `sight` on a host whose sidebar hides `hidden` (`agentHidden`).
    pub fn new(sight: &Sight, hidden: &[String]) -> Self {
        let mut groups: HashSet<String> = sight.projects.iter().cloned().collect();
        let mut lists = HashMap::new();
        let mut ids = HashSet::new();
        let hidden: HashSet<&str> = hidden.iter().map(String::as_str).collect();
        for session in &sight.sessions {
            if hidden.contains(session.path.as_str()) || !session.has_content() {
                continue;
            }
            let list = if session.chat {
                CHATS.to_owned()
            } else {
                sight
                    .worktrees
                    .get(&session.cwd)
                    .unwrap_or(&session.cwd)
                    .clone()
            };
            if list != CHATS && !sight.removed.contains(&list) {
                groups.insert(list.clone());
            }
            lists.insert(session.path.clone(), list);
            ids.insert(session.id.clone());
        }
        Self { groups, lists, ids }
    }

    fn group(&self, key: &str) -> bool {
        self.groups.contains(key)
    }

    fn session(&self, key: &str) -> bool {
        self.lists.contains_key(key)
    }

    fn in_list(&self, key: &str, list: &str) -> bool {
        self.lists.get(key).is_some_and(|of| of == list)
    }

    /// The layout (`SidebarLayout`) of `prefs` (`readSidebarPrefs`'s shape) the scope shows.
    pub fn read(&self, prefs: &Map<String, Value>) -> Value {
        let mut session_order = Map::new();
        for (list, order) in prefs
            .get("sessionOrder")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if list != CHATS && !self.group(list) {
                continue;
            }
            let visible: Vec<String> = list_of_value(order)
                .into_iter()
                .filter(|path| self.in_list(path, list))
                .collect();
            if !visible.is_empty() {
                session_order.insert(list.clone(), strings(&visible));
            }
        }
        let kept = |field: &str, visible: &dyn Fn(&str) -> bool| {
            let items: Vec<String> = list_of(prefs, field)
                .into_iter()
                .filter(|key| visible(key))
                .collect();
            strings(&items)
        };
        let group = |key: &str| self.group(key);
        let session = |key: &str| self.session(key);
        let id = |key: &str| self.ids.contains(key);
        json!({
            "pinnedGroups": kept("pinnedGroups", &group),
            "pinnedSessions": kept("pinnedSessions", &session),
            "archivedSessions": kept("archivedSessions", &id),
            "groupOrder": kept("groupOrder", &group),
            "sessionOrder": session_order,
            "groupAliases": entries(prefs, "groupAliases", group),
            "projectGroups": entries(prefs, "projectGroups", group),
            "projectColors": entries(prefs, "projectColors", group),
            "projectEmoji": entries(prefs, "projectEmoji", group),
            "sessionEmoji": entries(prefs, "sessionEmoji", session),
            "sessionParents": entries(prefs, "sessionParents", session),
        })
    }

    /// `change` as it lands on `prefs`: an order reaches only the visible slots. `None` when the change names a row
    /// the scope does not show, or is no layout change.
    pub fn change(&self, change: &Change, prefs: &Map<String, Value>) -> Option<Change> {
        let kept = match change {
            Change::SetGroupPinned { cwd, .. } | Change::SetGroupAlias { cwd, .. } => {
                self.group(cwd)
            }
            Change::SetSessionPinned { path, .. } => self.session(path),
            Change::SetSessionsArchived { ids, .. } => ids.iter().all(|id| self.ids.contains(id)),
            Change::SetGroupOrder { order } => {
                let visible = |key: &str| self.group(key);
                if !order.iter().all(|key| visible(key)) {
                    return None;
                }
                let current = list_of(prefs, "groupOrder");
                return Some(Change::SetGroupOrder {
                    order: reorder(&current, order, visible),
                });
            }
            Change::SetSessionOrder { list, order, moved } => {
                if list != CHATS && !self.group(list) {
                    return None;
                }
                let sent = order.len();
                let order: Vec<String> = order
                    .iter()
                    .filter(|key| self.in_list(key, list))
                    .cloned()
                    .collect();
                let slots: HashSet<&str> = order.iter().map(String::as_str).collect();
                // A paired view can include protected rows or lag a deletion. Neither is part of this gesture.
                match moved {
                    Some(moved) => {
                        if moved.path == moved.over
                            || !slots.contains(moved.path.as_str())
                            || !slots.contains(moved.over.as_str())
                        {
                            return None;
                        }
                    }
                    None if order.len() != sent => return None,
                    None => {}
                }
                let current = prefs
                    .get("sessionOrder")
                    .and_then(|lists| lists.get(list))
                    .map(list_of_value)
                    .unwrap_or_default();
                return Some(Change::SetSessionOrder {
                    list: list.clone(),
                    order: reorder(&current, &order, |key| slots.contains(key)),
                    moved: None,
                });
            }
            Change::SetEntry { field, key, value } => match field {
                EntryField::ProjectGroups
                | EntryField::ProjectColors
                | EntryField::ProjectEmoji => self.group(key),
                EntryField::SessionEmoji => self.session(key),
                EntryField::SessionParents => {
                    self.session(key)
                        && value
                            .as_deref()
                            .is_none_or(|parent| parent.is_empty() || self.session(parent))
                }
            },
            Change::RenameProjectGroup { .. } => true,
            _ => false,
        };
        kept.then(|| change.clone())
    }
}

fn list_of_value(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn unavailable() -> Fault {
    Fault::new(
        "sidebar_row_unavailable",
        "The sidebar row is not available on this host",
    )
}

/// The stored layout as `sight` shows it.
pub fn layout(file: &str, sight: &Sight) -> Result<Value, Fault> {
    let prefs = read(super::super::get(file, KEY)?.as_ref());
    Ok(Scope::new(sight, &list_of(&prefs, "agentHidden")).read(&prefs))
}

/// Applies one layout change a peer sent (`raw`) as `sight` scopes it, to the blob stored now and under its lock: an
/// order lands on the visible slots of the order stored then. A change naming a row the scope does not show is
/// refused and leaves the blob alone.
pub fn update(file: &str, sight: &Sight, raw: &Value, from: &str) -> Result<Applied, Fault> {
    let change = parse_change(raw)
        .ok_or_else(|| Fault::new("invalid_preference_key", "Invalid sidebar change"))?;
    let mut refused = false;
    let mut applied: Option<Change> = None;
    super::super::update(file, KEY, |current| {
        let mut state = read(current);
        let Some(scoped) =
            Scope::new(sight, &list_of(&state, "agentHidden")).change(&change, &state)
        else {
            refused = true;
            return None;
        };
        let moved = patch(&state, &scoped, now_ms());
        if moved.is_empty() {
            return None;
        }
        state.extend(moved);
        let stored = super::persist(state, &scoped);
        applied = Some(scoped);
        Some(stored)
    })?;
    if refused {
        return Err(unavailable());
    }
    Ok(Applied {
        log: applied.as_ref().and_then(|change| change.log(from)),
        change: applied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: &str, cwd: &str) -> Row {
        Row {
            path: path.into(),
            id: format!("id-{path}"),
            cwd: cwd.into(),
            message_count: Some(1.0),
            ..Row::default()
        }
    }

    fn sight() -> Sight {
        Sight {
            projects: vec!["/p".into()],
            removed: vec!["/gone".into()],
            worktrees: HashMap::from([("/p-wt".into(), "/p".into())]),
            sessions: vec![
                row("/a", "/p"),
                row("/b", "/p-wt"),
                row("/hidden", "/p"),
                Row {
                    chat: true,
                    ..row("/chat", "/work")
                },
                Row {
                    message_count: Some(0.0),
                    title: Some(" \u{feff}".into()),
                    ..row("/empty", "/p")
                },
                row("/q1", "/q"),
                row("/r", "/gone"),
            ],
        }
    }

    fn prefs(blob: Value) -> Map<String, Value> {
        read(Some(&blob))
    }

    fn change(raw: Value) -> Change {
        parse_change(&raw).expect("a change")
    }

    fn scoped(raw: Value, blob: Value) -> Option<Value> {
        let prefs = prefs(blob);
        let scope = Scope::new(&sight(), &list_of(&prefs, "agentHidden"));
        scope
            .change(&change(raw), &prefs)
            .map(|c| serde_json::to_value(c).unwrap())
    }

    #[test]
    fn reorder_moves_only_visible_slots() {
        let s = |items: &[&str]| items.iter().map(|&i| i.to_owned()).collect::<Vec<_>>();
        let visible = |k: &str| k != "x";
        assert_eq!(
            reorder(&s(&["a", "x", "b"]), &s(&["b", "a"]), visible),
            s(&["b", "x", "a"])
        );
        assert_eq!(
            reorder(&s(&["x", "a"]), &s(&["c", "a"]), visible),
            s(&["x", "c", "a"])
        );
        assert_eq!(
            reorder(&s(&["a", "b", "x"]), &s(&["b"]), visible),
            s(&["b", "x"])
        );
    }

    #[test]
    fn reads_only_what_the_scope_shows() {
        let blob = json!({
            "pinnedGroups": ["/p", "/q", "/gone", "dev\n/elsewhere"],
            "pinnedSessions": ["/a", "/hidden", "/empty", "/elsewhere.jsonl"],
            "archivedSessions": ["id-/a", "id-/hidden", "stale"],
            "agentHidden": ["/hidden"],
            "groupOrder": ["/q", "/x", "/p"],
            "sessionOrder": {
                "/p": ["/a", "/hidden", "/b", "/q1"],
                "\u{0}chats": ["/chat", "/a"],
                "/x": ["/a"],
                "/q": ["/gone.jsonl"],
            },
            "groupAliases": { "/p": "Shop", "/x": "Elsewhere" },
            "projectColors": { "/p": "red", "/x": "blue" },
            "sessionEmoji": { "/a": "🙂", "/hidden": "🙈" },
            "sessionParents": { "/b": "/a" },
        });
        let layout = Scope::new(&sight(), &["/hidden".into()]).read(&prefs(blob));
        assert_eq!(
            layout,
            json!({
                "pinnedGroups": ["/p", "/q"],
                "pinnedSessions": ["/a"],
                "archivedSessions": ["id-/a"],
                "groupOrder": ["/q", "/p"],
                "sessionOrder": { "/p": ["/a", "/b"], "\u{0}chats": ["/chat"] },
                "groupAliases": { "/p": "Shop" },
                "projectGroups": {},
                "projectColors": { "/p": "red" },
                "projectEmoji": {},
                "sessionEmoji": { "/a": "🙂" },
                "sessionParents": { "/b": "/a" },
            })
        );
    }

    #[test]
    fn a_group_order_lands_on_the_visible_slots() {
        let blob = json!({ "groupOrder": ["/p", "dev\n/x", "/q"] });
        assert_eq!(
            scoped(
                json!({ "op": "set-group-order", "order": ["/q", "/p"] }),
                blob.clone()
            ),
            Some(json!({ "op": "set-group-order", "order": ["/q", "dev\n/x", "/p"] }))
        );
        assert_eq!(
            scoped(
                json!({ "op": "set-group-order", "order": ["/q", "dev\n/x"] }),
                blob
            ),
            None
        );
    }

    #[test]
    fn a_session_order_keeps_hidden_rows_in_place() {
        let blob = json!({ "agentHidden": ["/hidden"], "sessionOrder": { "/p": ["/a", "/hidden", "/b"] } });
        assert_eq!(
            scoped(
                json!({ "op": "set-session-order", "list": "/p", "order": ["/b", "/a"] }),
                blob.clone()
            ),
            Some(
                json!({ "op": "set-session-order", "list": "/p", "order": ["/b", "/hidden", "/a"] })
            )
        );
        // Whole orders naming a row the sender cannot see are refused; a move ignores them.
        assert_eq!(
            scoped(
                json!({ "op": "set-session-order", "list": "/p", "order": ["/b", "/hidden", "/a"] }),
                blob.clone()
            ),
            None
        );
        let moved = json!({
            "op": "set-session-order", "list": "/p", "order": ["/b", "/hidden", "/a", "/deleted"],
            "move": { "path": "/b", "over": "/a" },
        });
        assert_eq!(
            scoped(moved, blob.clone()),
            Some(
                json!({ "op": "set-session-order", "list": "/p", "order": ["/b", "/hidden", "/a"] })
            )
        );
        for (path, over) in [("/hidden", "/a"), ("/b", "/deleted"), ("/a", "/a")] {
            let refused = json!({
                "op": "set-session-order", "list": "/p", "order": ["/b", "/a"],
                "move": { "path": path, "over": over },
            });
            assert_eq!(scoped(refused, blob.clone()), None, "{path} over {over}");
        }
        assert_eq!(
            scoped(
                json!({ "op": "set-session-order", "list": "/elsewhere", "order": [] }),
                blob.clone()
            ),
            None
        );
        assert_eq!(
            scoped(
                json!({ "op": "set-session-order", "list": "\u{0}chats", "order": ["/chat"] }),
                blob
            ),
            Some(json!({ "op": "set-session-order", "list": "\u{0}chats", "order": ["/chat"] }))
        );
    }

    #[test]
    fn rows_and_entries_must_be_visible() {
        let blob = json!({ "agentHidden": ["/hidden"] });
        let cases = [
            (
                json!({ "op": "set-group-pinned", "cwd": "/q", "pinned": true }),
                true,
            ),
            (
                json!({ "op": "set-group-pinned", "cwd": "/gone", "pinned": true }),
                false,
            ),
            (
                json!({ "op": "set-session-pinned", "path": "/b", "pinned": true }),
                true,
            ),
            (
                json!({ "op": "set-session-pinned", "path": "/hidden", "pinned": true }),
                false,
            ),
            (
                json!({ "op": "set-session-pinned", "path": "/empty", "pinned": true }),
                false,
            ),
            (
                json!({ "op": "set-sessions-archived", "ids": ["id-/a", "id-/chat"], "archived": true }),
                true,
            ),
            (
                json!({ "op": "set-sessions-archived", "ids": ["id-/a", "id-/hidden"], "archived": true }),
                false,
            ),
            (
                json!({ "op": "set-entry", "field": "projectColors", "key": "/p", "value": "red" }),
                true,
            ),
            (
                json!({ "op": "set-entry", "field": "projectEmoji", "key": "/x", "value": null }),
                false,
            ),
            (
                json!({ "op": "set-entry", "field": "sessionEmoji", "key": "/a", "value": "🙂" }),
                true,
            ),
            (
                json!({ "op": "set-entry", "field": "sessionParents", "key": "/b", "value": "/a" }),
                true,
            ),
            (
                json!({ "op": "set-entry", "field": "sessionParents", "key": "/b", "value": "" }),
                true,
            ),
            (
                json!({ "op": "set-entry", "field": "sessionParents", "key": "/b", "value": null }),
                true,
            ),
            (
                json!({ "op": "set-entry", "field": "sessionParents", "key": "/b", "value": "/hidden" }),
                false,
            ),
            (
                json!({ "op": "set-group-alias", "cwd": "/p", "alias": "Shop" }),
                true,
            ),
            (
                json!({ "op": "set-group-alias", "cwd": "/x", "alias": "Shop" }),
                false,
            ),
            (
                json!({ "op": "rename-project-group", "from": "Work", "to": null }),
                true,
            ),
            (
                json!({ "op": "set-rail-pin", "pin": "usage", "pinned": true }),
                false,
            ),
            (
                json!({ "op": "set-agent-hidden", "path": "/a", "hidden": true }),
                false,
            ),
        ];
        for (raw, kept) in cases {
            assert_eq!(
                scoped(raw.clone(), blob.clone()),
                kept.then_some(raw.clone()),
                "{raw}"
            );
        }
    }

    #[test]
    fn a_scoped_change_lands_on_the_order_stored_now_and_a_refusal_leaves_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json");
        let file = file.to_str().unwrap();
        let stored = json!({
            "agentHidden": ["/hidden"],
            "sessionOrder": { "/p": ["/a", "/hidden", "/b"] },
            "pinnedSessions": ["/hidden"],
        });
        super::super::super::set(file, KEY, stored).unwrap();
        let sight = sight();
        assert_eq!(
            layout(file, &sight).unwrap()["sessionOrder"],
            json!({ "/p": ["/a", "/b"] })
        );
        assert_eq!(layout(file, &sight).unwrap()["pinnedSessions"], json!([]));

        let order = json!({ "op": "set-session-order", "list": "/p", "order": ["/b", "/a"] });
        let applied = update(file, &sight, &order, "host").unwrap();
        assert_eq!(
            json!(applied),
            json!({
                "change": { "op": "set-session-order", "list": "/p", "order": ["/b", "/hidden", "/a"] },
                "log": { "source": "sidebar", "message": "set-session-order", "details": { "level": "info", "list": "/p", "count": 3, "from": "host" } },
            })
        );

        let hidden = json!({ "op": "set-session-pinned", "path": "/hidden", "pinned": false });
        let refused = update(file, &sight, &hidden, "host").err().unwrap();
        assert_eq!(refused.code, "sidebar_row_unavailable");
        let stored = read(super::super::super::get(file, KEY).unwrap().as_ref());
        assert_eq!(stored["pinnedSessions"], json!(["/hidden"]));
        assert_eq!(
            stored["sessionOrder"],
            json!({ "/p": ["/b", "/hidden", "/a"] })
        );
        assert!(update(file, &sight, &json!({ "op": "nope" }), "host").is_err());
    }
}
