//! A launch can restore a desktop or paired web layout before there is a live tab to
//! notify. Rebase only host-owned structured references. Message text, credentials and
//! similarly named workspaces on a different computer must remain byte-for-byte theirs.
use super::super::{
    AgentControl,
    fail::{Fail, R},
};
use super::bot_move::{rebased, within};
use crate::agent::user_mcp::{config, native_directory};
use crate::agentctl::journal::bots::FolderBindings;
use crate::server::Fault;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

fn problem(error: Fault) -> Fail {
    Fail::Tool(error.message)
}

fn profile_conflict() -> Fault {
    Fault::new(
        "bot_profile_conflict",
        "The destination has a separate launch profile.",
    )
}

fn stdio(server: &Value) -> bool {
    server["command"].is_string() && matches!(server["type"].as_str(), None | Some("stdio"))
}

/// Only typed path fields can follow a move. Remember which fields changed so
/// rollback leaves grants that already referred to the new name untouched.
fn profile_paths(profile: &mut Value, mut visit: impl FnMut(&str, &mut String)) {
    for name in ["sessionDir", "config"] {
        if let Some(Value::String(path)) = profile.get_mut(name) {
            visit(name, path);
        }
    }
    if let Some(dirs) = profile.get_mut("addDirs").and_then(Value::as_array_mut) {
        for (index, dir) in dirs.iter_mut().enumerate() {
            if let Value::String(path) = dir {
                visit(&format!("addDirs/{index}"), path);
            }
        }
    }
}

/// Project definitions travel with the directory. Always address the native Momo
/// store at the bot's *current* location, including during recovery.
fn mcp_paths(root: &Path, from: &str, to: &str) -> R<BTreeMap<String, String>> {
    let mut paths = BTreeMap::new();
    if !native_directory(root) {
        // The runtime ignores linked and legacy stores. Never follow or edit one.
        return Ok(paths);
    }
    let document = config::read(root, "mcp.json").map_err(problem)?;
    if let Some(servers) = document["mcpServers"].as_object() {
        for (name, server) in servers {
            if stdio(server)
                && let Some(path) = server["cwd"].as_str()
                && rebased(path, from, to) != path
            {
                paths.insert(crate::sha256_hex(name.as_bytes()), path.to_owned());
            }
        }
    }
    Ok(paths)
}

struct References<'a> {
    from: &'a str,
    to: &'a str,
    sessions: &'a HashMap<String, String>,
    bindings: Option<&'a FolderBindings>,
    restore: bool,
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

    /// Always derive both ends from a verified original. Reversing every path
    /// under the new prefix would also change unrelated, pre-existing settings.
    fn pair(&self, original: &str) -> (String, String) {
        if self.restore {
            (rebased(original, self.to, self.from), original.to_owned())
        } else {
            (original.to_owned(), rebased(original, self.from, self.to))
        }
    }

    fn mcp(&self, root: &Path, entries: &BTreeMap<String, String>) -> R<()> {
        if entries.is_empty() {
            return Ok(());
        }
        config::update_if(root, "mcp.json", |doc| {
            let mut changed = false;
            if let Some(servers) = doc.get_mut("mcpServers").and_then(Value::as_object_mut) {
                for (name, server) in servers {
                    if stdio(server)
                        && let Some(original) = entries.get(&crate::sha256_hex(name.as_bytes()))
                        && let Some(Value::String(path)) = server.get_mut("cwd")
                    {
                        let (before, after) = self.pair(original);
                        if *path == before && before != after {
                            *path = after;
                            changed = true;
                        }
                    }
                }
            }
            Ok(changed)
        })
        .map_err(problem)
    }

    fn profiles(&self, value: &mut Value) -> Result<(), Fault> {
        let (Some(bindings), Some(map)) = (self.bindings, value.as_object_mut()) else {
            return Ok(());
        };
        for (key, paths) in &bindings.launch_profiles {
            let (before, after) = self.pair(key);
            if before == after || !map.contains_key(&before) {
                continue;
            }
            if map.contains_key(&after) {
                // A concurrent settings edit won. Never inherit or replace its grants.
                if self.restore {
                    continue;
                }
                return Err(profile_conflict());
            }
            let mut profile = map.remove(&before).expect("found launch profile");
            profile_paths(&mut profile, |name, path| {
                if let Some(original) = paths.get(name) {
                    let (old, new) = self.pair(original);
                    if *path == old {
                        *path = new;
                    }
                }
            });
            map.insert(after, profile);
        }
        Ok(())
    }

    fn edit(&self, key: &str, value: &mut Value) -> Result<(), Fault> {
        match key {
            "launchProfiles" => self.profiles(value)?,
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
        Ok(())
    }
}

impl AgentControl {
    /// Resolve bindings before the rename, while the source still exists. A
    /// conflicting profile must not silently grant a bot another workspace's tools.
    pub(super) fn folder_bindings(&self, from: &str, to: &str) -> R<Option<Box<FolderBindings>>> {
        let mut bindings = FolderBindings::default();
        let prefs = self.bots().profile().map(|path| path.join("prefs.json"));
        if let Some(file) = prefs
            && let Some(Value::Object(mut profiles)) =
                crate::prefs::get(&file.to_string_lossy(), "launchProfiles").map_err(problem)?
        {
            let mut destinations = HashSet::new();
            for (key, profile) in &mut profiles {
                if !Path::new(key).is_absolute() {
                    continue;
                }
                let new = rebased(key, from, to);
                if (within(key, to) && !within(key, from)) || !destinations.insert(new.clone()) {
                    return Err(problem(profile_conflict()));
                }
                if new != *key {
                    let paths = bindings.launch_profiles.entry(key.clone()).or_default();
                    profile_paths(profile, |name, path| {
                        if rebased(path, from, to) != *path {
                            paths.insert(name.to_owned(), path.clone());
                        }
                    });
                }
            }
        }
        bindings.project_mcp = mcp_paths(&Path::new(from).join(".momo"), from, to)?;
        if within(from, &self.momo_home.to_string_lossy()) {
            bindings.user_mcp = mcp_paths(&self.momo_home.join(".momo"), from, to)?;
        }
        Ok((bindings != FolderBindings::default()).then(|| Box::new(bindings)))
    }

    pub(super) fn move_layouts(
        &self,
        from: &str,
        to: &str,
        sessions: &HashMap<String, String>,
        bindings: Option<&FolderBindings>,
        restore: bool,
    ) -> R<()> {
        let refs = References {
            from,
            to,
            sessions,
            bindings,
            restore,
        };
        if let Some(bindings) = bindings {
            refs.mcp(&Path::new(to).join(".momo"), &bindings.project_mcp)?;
            refs.mcp(&self.momo_home.join(".momo"), &bindings.user_mcp)?;
        }
        let Some(file) = self.bots().profile().map(|p| p.join("prefs.json")) else {
            return Ok(());
        };
        crate::prefs::edit_existing_checked(
            &file.to_string_lossy(),
            &[
                "launchProfiles",
                "tabLayout",
                "tabLayouts",
                "webTabLayouts",
                "agentClosedChildren",
                "sidebar",
                "lastProject",
            ],
            |key, value| refs.edit(key, value),
        )
        .map_err(problem)
    }
}
