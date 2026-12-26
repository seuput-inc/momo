//! A launch can restore a desktop or paired web layout before there is a live tab to
//! notify. Rebase only host-owned structured references. Message text, credentials and
//! similarly named workspaces on a different computer must remain byte-for-byte theirs.
use super::super::{
    AgentControl,
    fail::{Fail, R},
};
use super::bot_move::rebased;
use serde_json::Value;
use std::collections::HashMap;

struct References<'a> {
    from: &'a str,
    to: &'a str,
    sessions: &'a HashMap<String, String>,
}

impl References<'_> {
    fn path(&self, field: Option<&mut Value>) {
        if let Some(Value::String(path)) = field {
            *path = rebased(path, self.from, self.to);
        }
    }

    fn session(&self, field: Option<&mut Value>) {
        if let Some(Value::String(path)) = field
            && let Some(new) = self.sessions.get(path)
        {
            path.clone_from(new);
        }
    }

    fn tab(&self, tab: &mut Value) {
        let local = tab["device"].is_null() || tab["device"] == "";
        if local {
            self.path(tab.get_mut("cwd"));
            self.session(tab.get_mut("sessionPath"));
            self.session(tab.get_mut("path"));
            if let Some(handle) = tab.get_mut("resumeHandle") {
                self.path(handle.get_mut("cwd"));
            }
            if let Some(worktree) = tab.get_mut("worktree") {
                self.path(worktree.get_mut("path"));
                self.path(worktree.get_mut("baseCwd"));
            }
        }
        // A remote worker can have a local opener and vice versa.
        if tab["openedByDevice"] == ""
            || (tab["openedByDevice"].is_null() && (local || tab["openedBy"].is_string()))
        {
            self.session(tab.get_mut("openedBy"));
            self.session(tab.get_mut("openedBySession"));
        }
    }

    fn layout(&self, value: &mut Value) {
        let active = value["activeIndex"].as_u64().unwrap_or(0) as usize;
        if value["device"].is_null() && value["tabs"][active]["device"].is_null() {
            self.path(value.get_mut("cwd"));
        }
        for tab in value
            .get_mut("tabs")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            self.tab(tab);
        }
    }

    fn sidebar(&self, value: &mut Value) {
        for name in [
            "groupOrder",
            "pinnedGroups",
            "pinnedSessions",
            "archivedSessions",
        ] {
            if let Some(list) = value.get_mut(name).and_then(Value::as_array_mut) {
                for entry in list {
                    if matches!(name, "groupOrder" | "pinnedGroups") {
                        self.path(Some(entry));
                    } else {
                        self.session(Some(entry));
                    }
                }
            }
        }
        for name in [
            "workspaceLastUsed",
            "groupAliases",
            "projectGroups",
            "projectColors",
            "projectEmoji",
            "sessionOrder",
            "sessionEmoji",
            "sessionParents",
        ] {
            let Some(map) = value.get_mut(name).and_then(Value::as_object_mut) else {
                continue;
            };
            if name == "sessionOrder" {
                for paths in map
                    .iter_mut()
                    .filter(|(key, _)| !key.contains('\n'))
                    .filter_map(|(_, v)| v.as_array_mut())
                {
                    for path in paths {
                        self.session(Some(path));
                    }
                }
            } else if name == "sessionParents" {
                for parent in map.values_mut() {
                    self.session(Some(parent));
                }
            }
            let keys = map
                .keys()
                .filter_map(|old| {
                    let new = if matches!(name, "sessionEmoji" | "sessionParents") {
                        self.sessions.get(old)?.clone()
                    } else {
                        rebased(old, self.from, self.to)
                    };
                    (new != *old && !map.contains_key(&new)).then(|| (old.clone(), new))
                })
                .collect::<Vec<_>>();
            for (old, new) in keys {
                if let Some(item) = map.remove(&old) {
                    map.entry(new).or_insert(item);
                }
            }
        }
    }

    fn edit(&self, key: &str, value: &mut Value) {
        match key {
            "tabLayout" => self.layout(value),
            "tabLayouts" => {
                for layout in value.as_array_mut().into_iter().flatten() {
                    self.layout(layout);
                }
            }
            "webTabLayouts" => {
                if let Some(windows) = value.as_object_mut() {
                    for layout in windows.values_mut() {
                        self.layout(layout);
                    }
                }
            }
            "agentClosedChildren" => {
                for child in value.as_array_mut().into_iter().flatten() {
                    self.tab(child);
                }
            }
            "sidebar" => self.sidebar(value),
            "lastProject" => self.path(Some(value)),
            _ => {}
        }
    }
}

impl AgentControl {
    pub(super) fn move_layouts(
        &self,
        from: &str,
        to: &str,
        sessions: &HashMap<String, String>,
    ) -> R<()> {
        let Some(file) = self.bots().profile().map(|p| p.join("prefs.json")) else {
            return Ok(());
        };
        let refs = References { from, to, sessions };
        crate::prefs::edit_existing_checked(
            &file.to_string_lossy(),
            &[
                "tabLayout",
                "tabLayouts",
                "webTabLayouts",
                "agentClosedChildren",
                "sidebar",
                "lastProject",
            ],
            |key, value| refs.edit(key, value),
        )
        .map_err(|fault| Fail::Tool(fault.message))
    }
}
