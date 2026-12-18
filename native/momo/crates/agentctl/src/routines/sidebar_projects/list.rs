//! A single transition for a live list and for an isolated list with supplied folder facts.
//! Sessions own only the entries they brought in. A failed index read is never an empty index.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agentctl::service::sessions::worktrees::path_key;
use crate::remote::devices::tab::is_momo_worktree_folder;
use crate::server::Fault;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Project {
    pub path: String,
    added_at: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    missing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    by: Option<String>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct List {
    pub projects: Vec<Project>,
    pub removed: Vec<String>,
    pub worktrees: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    worktree_kinds: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    autopilot_runs: BTreeMap<String, Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    gone: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Catalog {
    pub sessions: Option<Vec<Value>>,
    pub owners: Vec<String>,
    scratch: HashMap<String, Vec<String>>,
    bindings: HashMap<String, String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Roots {
    pub chats: Vec<String>,
    pub bots_root: Option<String>,
}

impl Roots {
    pub fn chat(&self, path: &str) -> bool {
        self.chats.iter().any(|c| path_key(c) == path_key(path))
    }

    fn bot(&self, path: &str) -> bool {
        let Some(root) = self.bots_root.as_deref() else {
            return false;
        };
        let key = path_key(path);
        crate::paths::managed_bot_roots(Path::new(root))
            .iter()
            .any(|base| {
                let base = path_key(&base.to_string_lossy());
                key == base
                    || key.strip_prefix(&base).is_some_and(|tail| {
                        tail.starts_with('/') && !tail.split('/').any(|part| part == "..")
                    })
            })
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Folders {
    aliases: HashMap<String, String>,
    pub projects: HashMap<String, Option<String>>,
    pub kinds: HashMap<String, String>,
    pub runs: HashMap<String, Value>,
    pub missing: HashSet<String>,
}

#[derive(Serialize)]
pub(super) struct Change {
    pub list: List,
    pub claim: Option<String>,
    pub ended: Vec<String>,
    pub remove: Option<String>,
}

fn canonical(path: &str) -> String {
    if !cfg!(windows)
        && let Ok(real) = std::fs::canonicalize(path)
        && let Some(real) = real.to_str()
    {
        return real.to_owned();
    }
    path.to_owned()
}

pub(super) fn refuse_foreign(path: &str, foreign: &[String]) -> Result<(), Fault> {
    if foreign
        .iter()
        .any(|other| path_key(other) == path_key(path))
    {
        return Err(Fault::new(
            "profile_project_foreign",
            format!("{path} belongs to another profile"),
        ));
    }
    Ok(())
}

fn has_content(row: &Value) -> bool {
    row["messageCount"].as_f64().is_some_and(|n| n > 0.0)
        || ["title", "firstMessage"].iter().any(|key| {
            row[key].as_str().is_some_and(|s| {
                !s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                    .is_empty()
            })
        })
}

/// A branch the tab knows before git can read the new checkout. Match the page's `autopilotRunOf`.
fn run_of(branch: &str) -> Option<Value> {
    let name = branch.strip_prefix("autopilot/")?;
    for (at, _) in name.match_indices("-c") {
        if at > 0
            && let Some((cycle, slug)) = name[at + 2..].split_once('-')
            && !cycle.is_empty()
            && cycle.bytes().all(|c| c.is_ascii_digit())
            && slug.split('-').all(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
        {
            return Some(json!({"run":&name[..at], "child":true}));
        }
    }
    Some(json!({"run":name, "child":false}))
}

impl List {
    pub fn paths(&self) -> Vec<String> {
        self.projects.iter().map(|p| p.path.clone()).collect()
    }

    /// Merge older symlink spellings. An explicit registration wins, and the earliest date stays.
    fn real_paths(&mut self, folders: &Folders) {
        if folders.aliases.is_empty() {
            return;
        }
        let mut seen = HashMap::<String, usize>::new();
        let mut merged = Vec::<Project>::new();
        for mut entry in self.projects.drain(..) {
            entry.path = folders.real(&entry.path);
            if let Some(&i) = seen.get(&entry.path) {
                let kept = &mut merged[i];
                kept.added_at = kept.added_at.min(entry.added_at);
                kept.missing &= entry.missing;
                if entry.by.is_none() {
                    kept.by = None;
                }
            } else {
                seen.insert(entry.path.clone(), merged.len());
                merged.push(entry);
            }
        }
        self.projects = merged;
        let mut removed = HashSet::new();
        self.removed = self
            .removed
            .iter()
            .map(|s| folders.real(s))
            .filter(|s| removed.insert(s.clone()))
            .collect();
    }

    fn marked_project(&self, cwd: &str, found: &[String]) -> Option<String> {
        if !is_momo_worktree_folder(cwd) {
            return None;
        }
        let repo = Path::new(cwd).parent()?;
        let workspace = repo.parent()?;
        if !path_key(workspace.to_str()?).ends_with("/momo/workspaces") {
            return None;
        }
        let mark = std::fs::read_to_string(repo.join(crate::paths::REPO_MARK)).ok()?;
        let key = path_key(mark.trim());
        self.projects
            .iter()
            .filter(|p| !p.missing)
            .map(|p| &p.path)
            .chain(found)
            .find(|p| path_key(p) == key)
            .cloned()
    }

    pub fn transition(mut self, request: &Value, inputs: &Inputs<'_>) -> Result<Change, Fault> {
        let mut claim = None;
        let mut remove = None;
        let mut ended = Vec::new();
        let path = request["path"].as_str().unwrap_or_default();
        match request["action"].as_str() {
            Some("remove") => {
                refuse_foreign(path, inputs.foreign)?;
                if !self.removed.iter().any(|p| p == path)
                    || self.projects.iter().any(|p| p.path == path)
                {
                    self.projects.retain(|p| p.path != path);
                    self.removed.retain(|p| p != path);
                    self.removed.push(path.to_owned());
                    remove = Some(path.to_owned());
                }
            }
            Some("add") => {
                self.real_paths(inputs.folders);
                let path = inputs.folders.real(path);
                if !path.is_empty() && !inputs.roots.bot(&path) && !inputs.roots.chat(&path) {
                    let project = inputs.project(&path).unwrap_or(&path);
                    if !inputs.roots.chat(project) {
                        refuse_foreign(project, inputs.foreign)?;
                        claim = Some(project.to_owned());
                        if let Some(entry) = self.projects.iter_mut().find(|p| p.path == project) {
                            if entry.by.take().is_some() {
                                entry.missing = false;
                            }
                        } else {
                            self.projects.push(Project {
                                path: project.to_owned(),
                                added_at: inputs.now,
                                by: None,
                                missing: false,
                            });
                        }
                        self.removed.retain(|p| p != project);
                    }
                }
            }
            Some("get") if request["registeredOnly"] != true => {
                self.real_paths(inputs.folders);
                ended = self.sync(inputs);
            }
            _ => {}
        }
        Ok(Change {
            list: self,
            claim,
            ended,
            remove,
        })
    }

    fn sync(&mut self, inputs: &Inputs<'_>) -> Vec<String> {
        let catalog = inputs.catalog;
        let sessions = catalog.sessions.as_deref().unwrap_or_default();
        let mut newest = HashMap::<&str, f64>::new();
        let mut folders = Vec::new();
        let mut session_cwds = HashMap::new();
        for row in sessions {
            let cwd = row["cwd"].as_str().unwrap_or_default();
            if let Some(file) = row["path"].as_str() {
                session_cwds.insert(path_key(file), cwd);
            }
            if cwd.is_empty()
                || row["kind"] == "chat"
                || row["botChatId"].as_str().is_some_and(|id| !id.is_empty())
                || !has_content(row)
                || inputs.roots.chat(cwd)
                || inputs.roots.bot(cwd)
            {
                continue;
            }
            let start = row["created"]
                .as_str()
                .and_then(crate::clock::parse_iso)
                .unwrap_or_default();
            let latest = newest.entry(cwd).or_insert_with(|| {
                folders.push(cwd);
                0.0
            });
            *latest = latest.max(start);
        }
        folders.extend(catalog.owners.iter().map(String::as_str));
        if catalog.sessions.is_none() {
            folders.extend(self.worktrees.keys().chain(&self.gone).map(String::as_str));
        }
        let mut seen = HashSet::new();
        folders.retain(|p| seen.insert(*p));
        // A scratch directory belongs to its latest non-scratch owner. Unknown owners are chats.
        let resolve = |cwd: &str| -> Option<String> {
            if let Some(owners) = catalog.scratch.get(cwd) {
                return match owners
                    .iter()
                    .rev()
                    .filter_map(|file| session_cwds.get(&path_key(file)))
                    .find(|owner| !catalog.scratch.contains_key(**owner))
                {
                    Some(owner) => inputs.project(owner).map(str::to_owned),
                    None => inputs.roots.chats.first().cloned(),
                };
            }
            inputs.project(cwd).map(str::to_owned)
        };
        let mut found = Vec::<String>::new();
        let mut times = HashMap::<String, f64>::new();
        let mut worktrees = BTreeMap::new();
        self.worktree_kinds.clear();
        self.autopilot_runs.clear();
        let mut gone = Vec::new();
        for cwd in folders {
            let Some(project) = resolve(cwd) else {
                gone.push(cwd.to_owned());
                if let Some(was) = self
                    .worktrees
                    .get(cwd)
                    .cloned()
                    .or_else(|| self.marked_project(cwd, &found))
                    && !inputs.roots.chat(&was)
                {
                    worktrees.insert(cwd.to_owned(), was);
                }
                continue;
            };
            if inputs.roots.chat(&project) {
                continue;
            }
            if project != cwd {
                worktrees.insert(cwd.to_owned(), project.clone());
                if let Some(kind) = inputs.folders.kinds.get(cwd) {
                    self.worktree_kinds.insert(cwd.to_owned(), kind.clone());
                }
                if let Some(run) = inputs
                    .folders
                    .runs
                    .get(cwd)
                    .cloned()
                    .or_else(|| catalog.bindings.get(cwd).and_then(|b| run_of(b)))
                {
                    self.autopilot_runs.insert(cwd.to_owned(), run);
                }
            }
            if let Some(&date) = newest.get(cwd) {
                record(&mut times, &mut found, project, date);
            }
        }
        let mut moved = HashSet::new();
        for p in &self.projects {
            if !p.missing
                && let Some(root) = resolve(&p.path)
                && root != p.path
                && !inputs.roots.chat(&root)
            {
                worktrees.insert(p.path.clone(), root.clone());
                moved.insert(p.path.clone());
                record(&mut times, &mut found, root, p.added_at);
            }
        }
        let mut ended = Vec::new();
        self.projects.retain_mut(|p| {
            p.missing = inputs.folders.missing.contains(&p.path);
            let expired = catalog.sessions.is_some()
                && p.by.is_some()
                && !times.contains_key(&p.path)
                && !inputs.pinned.contains(&p.path);
            let left = moved.contains(&p.path)
                || expired
                || inputs.roots.bot(&p.path)
                || (p.missing && is_momo_worktree_folder(&p.path));
            if left {
                ended.push(p.path.clone());
            }
            !left
        });
        let listed: HashSet<_> = self
            .projects
            .iter()
            .map(|p| p.path.clone())
            .chain(self.removed.iter().cloned())
            .collect();
        for path in found {
            let missing = inputs.folders.missing.contains(&path);
            if listed.contains(&path) || (missing && is_momo_worktree_folder(&path)) {
                continue;
            }
            let time = times[&path];
            self.projects.push(Project {
                path,
                added_at: if time > 0.0 { time } else { inputs.now },
                by: Some("sessions".into()),
                missing,
            });
        }
        gone.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        self.gone = gone;
        self.worktrees = worktrees;
        ended
    }
}

fn record(times: &mut HashMap<String, f64>, found: &mut Vec<String>, project: String, date: f64) {
    let newest = times.entry(project.clone()).or_insert_with(|| {
        found.push(project);
        0.0
    });
    *newest = newest.max(date);
}

pub(super) struct Inputs<'a> {
    pub roots: &'a Roots,
    pub catalog: &'a Catalog,
    pub folders: &'a Folders,
    pub now: f64,
    pub pinned: &'a [String],
    pub foreign: &'a [String],
}

impl Inputs<'_> {
    fn project<'a>(&'a self, path: &'a str) -> Option<&'a str> {
        self.folders
            .projects
            .get(path)
            .map_or(Some(path), |p| p.as_deref())
    }
}

impl Folders {
    fn real(&self, path: &str) -> String {
        self.aliases
            .get(path)
            .cloned()
            .unwrap_or_else(|| path.to_owned())
    }

    /// Git takes precedence over the .git-file fallback. Avoid probing every ordinary folder
    /// again on every index tick, but always recheck existence and live worktree branches.
    pub async fn probe(
        list: &List,
        request: &Value,
        catalog: &Catalog,
        roots: &Roots,
        ordinary: &mut HashSet<String>,
    ) -> Self {
        let mut folders = Self::default();
        let mut candidates = HashSet::new();
        if request["action"] == "add" || request["action"] == "get" {
            for path in list
                .projects
                .iter()
                .map(|p| p.path.as_str())
                .chain(list.removed.iter().map(String::as_str))
                .chain(request["path"].as_str())
            {
                let real = canonical(path);
                if real != path {
                    folders.aliases.insert(path.to_owned(), real);
                }
            }
        }
        if request["action"] == "add" {
            if let Some(path) = request["path"].as_str() {
                candidates.insert(folders.real(path));
            }
        } else if request["action"] == "get" && request["registeredOnly"] != true {
            candidates.extend(list.projects.iter().map(|p| folders.real(&p.path)));
            candidates.extend(catalog.owners.iter().cloned());
            match &catalog.sessions {
                Some(sessions) => candidates.extend(
                    sessions
                        .iter()
                        .filter_map(|s| s["cwd"].as_str().map(str::to_owned)),
                ),
                None => candidates.extend(list.worktrees.keys().chain(&list.gone).cloned()),
            }
        }
        if request["action"] == "get" {
            ordinary.retain(|cwd| candidates.contains(cwd));
        }
        let mut probe = Vec::new();
        for cwd in candidates {
            if !Path::new(&cwd).is_dir() {
                ordinary.remove(&cwd);
                folders.missing.insert(cwd.clone());
                folders.projects.insert(cwd, None);
                continue;
            }
            if (request["action"] != "add" && ordinary.contains(&cwd))
                || roots.chat(&cwd)
                || roots.bot(&cwd)
                || catalog.scratch.contains_key(&cwd)
            {
                continue;
            }
            probe.push(cwd);
        }
        // A repository's linked folders share one branch listing, even on the first index tick.
        for (cwd, origin) in crate::git::project::project_origins(probe).await {
            let tree = &origin["worktree"];
            let linked = if tree.is_object() {
                if let Some(kind) = tree["kind"].as_str() {
                    folders.kinds.insert(cwd.clone(), kind.to_owned());
                }
                if let Some(run) = tree["branch"].as_str().and_then(run_of) {
                    folders.runs.insert(cwd.clone(), run);
                }
                origin["root"].as_str().map(str::to_owned)
            } else {
                crate::fs::linked_root(Path::new(&cwd))
            };
            if let Some(root) = linked {
                if !Path::new(&root).is_dir() {
                    folders.missing.insert(root.clone());
                }
                folders.projects.insert(cwd, Some(root));
            } else {
                ordinary.insert(cwd);
            }
        }
        folders
    }
}
