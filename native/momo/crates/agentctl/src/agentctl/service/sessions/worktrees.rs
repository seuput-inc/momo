//! `momo_sessions` with scope `worktrees` (`momo worktree ps`): every checkout sessions run in, on this computer and
//! on each paired device, one row per computer and folder, newest activity first. Read-only: it reads main's
//! snapshot (open tabs, summaries), the saved-session index of each computer that answers, and, for this computer's
//! folders, the git origin cache the sidebar fills (`git::project::project_origins`); it never focuses, opens or
//! wakes a tab. Rows of computers that did not answer are missing, and the answer says so (`partial`, `notices`).
//!
//! Each row's `address` is `<computer>:<path>` (`local` for this computer, else the paired device's id), so two
//! computers with the same folder never share one. `select` (the CLI's `worktree show`) picks rows by address, path,
//! worktree name, branch or folder name before `limit` cuts, so a row past the first page is still found.
//!
//! A session the user hid from agents never shows here, by title, first message or step: a hidden tab, a saved row
//! its computer marks hidden (a paired host marks its own, `agent-session-list.ts`), and a tab open elsewhere whose
//! computer's list says it is hidden or did not answer (nothing can say it is not) are all left out. Fail closed: a
//! paired host's tab or a session open elsewhere lends its title only when its computer's saved list holds it as
//! shown; one the list does not hold (not saved yet, or an index that could not be read) counts without its title.
//! A computer that cannot read its saved list answers an error, so its rows are missing and the answer is partial.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::super::AgentControl;
use super::super::fail::{R, fail};
use super::super::text::saved_id_of_path;
use super::super::types::{
    ControlDevice, ControlTab, DeviceState, ListArgs, StoredSession, TabStatus, TabWorktree,
};
use super::super::util::join;
use crate::agentctl::app::text::iso_ms;
use crate::agentctl::journal::items::parse_iso;
use crate::control::SessionState;

/// The computer id of this computer in an address.
pub const LOCAL: &str = "local";

/// How long the git origins of this computer's folders may take; past it rows go without repo and branch.
const ORIGINS_TIMEOUT: Duration = Duration::from_secs(4);

/// `30m`, `2h`, `7d`, `1w`, `90s`: the age a `since` names, in ms.
pub fn since_ms(text: &str) -> Option<f64> {
    let text = text.trim();
    let unit = text.chars().last()?;
    let count: u64 = text[..text.len() - unit.len_utf8()].parse().ok()?;
    let seconds = match unit {
        's' => 1,
        'm' => 60,
        'h' => 3_600,
        'd' => 86_400,
        'w' => 604_800,
        _ => return None,
    };
    Some(count.checked_mul(seconds)? as f64 * 1000.0)
}

/// A Windows path: a drive (`C:`), a UNC share (`\\host`) or any backslash.
fn windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') || path.contains('\\')
}

/// `path` without trailing separators, a root (`/`, `C:\`) kept whole: how a row shows its folder.
fn display_path(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let bytes = trimmed.as_bytes();
    if trimmed.is_empty() {
        return path.chars().take(1).collect();
    }
    if bytes.len() == 2 && bytes[1] == b':' && path.len() > 2 {
        // `C:\` or `C:/`: the drive's root, not the drive's current folder `C:`.
        return path[..3].to_owned();
    }
    trimmed.to_owned()
}

/// One folder however it is written: separators, case on Windows, a trailing separator. Grouping and `select`
/// compare these, so `C:\Repo\App`, `c:/repo/app/` and `C:/Repo/App` are one checkout and `C:\` stays a root.
pub fn path_key(path: &str) -> String {
    let shown = display_path(path);
    if windows_path(&shown) {
        shown.replace('\\', "/").to_lowercase()
    } else {
        shown
    }
}

/// Folder filters are substrings, and the agent asking can be on another OS.
pub(super) fn folder_matches(cwd: &str, folder: &str) -> bool {
    if cwd.contains(folder) {
        return true;
    }
    let Some(cwd) = super::super::host::windows_session_path(cwd) else {
        return false;
    };
    let needle = super::super::host::windows_session_path(folder)
        .unwrap_or_else(|| folder.replace('/', "\\"));
    path_key(&cwd).contains(&path_key(&needle).to_lowercase())
}

fn base_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
}

/// The rows `select` names among `rows`: by exact address alone when one has it; else, on the computer a
/// `<computer>:` prefix names (an id, `local`, or a device name), by path, then by worktree name, branch or folder name.
fn selects(rows: Vec<(Option<f64>, Value)>, select: &str) -> Vec<(Option<f64>, Value)> {
    let text = |row: &Value, key: &str| row[key].as_str().unwrap_or("").to_owned();
    let on = |row: &Value, computer: &str| {
        text(row, "device") == computer || text(row, "deviceName").eq_ignore_ascii_case(computer)
    };
    let prefixed = select.split_once(':').filter(|(computer, rest)| {
        !rest.is_empty() && rows.iter().any(|(_, row)| on(row, computer))
    });
    if let Some((computer, rest)) = prefixed {
        let exact: Vec<_> = rows
            .iter()
            .filter(|(_, row)| {
                text(row, "device") == computer && path_key(&text(row, "path")) == path_key(rest)
            })
            .cloned()
            .collect();
        if !exact.is_empty() {
            return exact;
        }
    }
    let (scoped, wanted): (Vec<_>, &str) = match prefixed {
        Some((computer, rest)) => (
            rows.into_iter()
                .filter(|(_, row)| on(row, computer))
                .collect(),
            rest,
        ),
        None => (rows, select),
    };
    let by_path: Vec<_> = scoped
        .iter()
        .filter(|(_, row)| path_key(&text(row, "path")) == path_key(wanted))
        .cloned()
        .collect();
    if !by_path.is_empty() {
        return by_path;
    }
    scoped
        .into_iter()
        .filter(|(_, row)| {
            row["name"].as_str() == Some(wanted)
                || row["branch"].as_str() == Some(wanted)
                || base_name(&text(row, "path")) == wanted
        })
        .collect()
}

fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Working => "working",
        SessionState::Blocked => "blocked",
        SessionState::Idle => "idle",
        SessionState::Starting => "starting",
        SessionState::Stopped => "stopped",
    }
}

/// One session seen in a checkout: open in a tab here, open elsewhere, or only saved.
struct Entry {
    computer: String,
    folder: String,
    session: String,
    tab: Option<String>,
    title: String,
    state: &'static str,
    modified: Option<f64>,
    /// Open in a tab whose omp runs now (its activity is now while it works, waits or starts).
    live: bool,
    bot: bool,
    agent: bool,
    worktree: Option<TabWorktree>,
}

impl Entry {
    fn activity(&self, now: f64) -> Option<f64> {
        if self.live && matches!(self.state, "working" | "blocked" | "starting") {
            return Some(now);
        }
        self.modified
    }
}

/// Newest activity first; a tie goes by folder as written, then session, so the same entries always give the same
/// row (its folder, latest session and order), never the order a map was read in.
fn newest_first(a: &Entry, b: &Entry, now: f64) -> std::cmp::Ordering {
    b.activity(now)
        .unwrap_or(f64::MIN)
        .total_cmp(&a.activity(now).unwrap_or(f64::MIN))
        .then_with(|| a.folder.cmp(&b.folder))
        .then_with(|| a.session.cmp(&b.session))
}

/// What a computer's answer added: its saved sessions, or why there are none.
struct Reach {
    device: Option<ControlDevice>,
    stored: Option<Vec<StoredSession>>,
    notice: Option<String>,
}

impl AgentControl {
    /// `momo_sessions {scope: "worktrees"}`: the rows as one JSON document (the module's comment).
    pub(in crate::agentctl::service) async fn list_worktrees(
        &self,
        tabs: &[ControlTab],
        args: &ListArgs,
    ) -> R<String> {
        let since = match args.since.as_deref().filter(|since| !since.is_empty()) {
            None => None,
            Some(text) => match since_ms(text) {
                Some(ms) => Some(ms),
                None => return fail("since is an age such as 30m, 2h, 7d or 1w."),
            },
        };
        if args
            .status
            .as_deref()
            .is_some_and(|status| !status.is_empty())
            || args.mine == Some(true)
            || args.query.as_deref().is_some_and(|query| !query.is_empty())
        {
            return fail(
                "status, mine and query filter sessions; with scope worktrees narrow by device, folder or since.",
            );
        }
        let scope = match &args.device {
            None => None,
            Some(name) => Some(self.device(name)?),
        };
        let state = self.host.state();
        let computers: Vec<Option<ControlDevice>> = match &scope {
            None => std::iter::once(None)
                .chain(state.devices.iter().cloned().map(Some))
                .collect(),
            Some(one) => vec![one.clone()],
        };
        let reached: Vec<Reach> = join::all(
            computers
                .iter()
                .map(|computer| join::boxed(self.reach_stored(computer.clone())))
                .collect(),
        )
        .await;
        let now = self.now();
        let computer_of = |device: Option<&str>| -> String {
            device
                .filter(|device| !device.is_empty())
                .unwrap_or(LOCAL)
                .to_owned()
        };
        let wanted = |computer: &str| {
            computers.iter().any(|wanted| {
                wanted.as_ref().map_or(LOCAL, |device| device.id.as_str()) == computer
            })
        };
        let parent_of = |tab: &ControlTab| {
            tab.opened_by_session.is_some() || state.parent_of(&tab.tab_id).is_some()
        };

        // The saved sessions by computer and file: their time, and the rows no tab or summary covers. A hidden one
        // is only remembered as hidden; the computers whose list answered are the ones whose tabs can be told apart.
        // Ordered, so rows that tie on time come out the same on every read.
        let mut saved: BTreeMap<(String, String), &StoredSession> = BTreeMap::new();
        let mut hidden: HashSet<(String, String)> = HashSet::new();
        let mut listed: HashSet<String> = HashSet::new();
        for reach in &reached {
            if reach.stored.is_some() {
                listed.insert(
                    reach
                        .device
                        .as_ref()
                        .map_or(LOCAL, |device| device.id.as_str())
                        .to_owned(),
                );
            }
            for row in reach.stored.iter().flatten() {
                let key = (computer_of(row.device.as_deref()), row.path.clone());
                if row.hidden {
                    hidden.insert(key);
                } else {
                    saved.insert(key, row);
                }
            }
        }
        // Whether `computer`'s list answered and does not mark the session at `path` hidden from agents.
        let shown = |computer: &str, path: Option<&str>| {
            listed.contains(computer)
                && path.is_none_or(|path| !hidden.contains(&(computer.to_owned(), path.to_owned())))
        };
        // Whether `computer`'s list holds the session at `path` as shown: only then may its title be told.
        let vouched = |computer: &str, path: Option<&str>| {
            path.is_some_and(|path| saved.contains_key(&(computer.to_owned(), path.to_owned())))
        };
        let modified_of = |computer: &str, path: Option<&str>| {
            path.and_then(|path| saved.get(&(computer.to_owned(), path.to_owned())))
                .and_then(|row| parse_iso(&row.modified))
        };

        let mut entries: Vec<Entry> = Vec::new();
        let mut covered: std::collections::HashSet<(String, String)> = Default::default();
        for tab in tabs.iter().filter(|tab| !tab.hidden) {
            let computer = computer_of(tab.device.as_deref());
            // This computer's own tabs say whether they are hidden (`tab.hidden`, above); a paired host's, its list.
            if !wanted(&computer)
                || (computer != LOCAL && !shown(&computer, tab.session_path.as_deref()))
            {
                continue;
            }
            let folder = tab
                .worktree
                .as_ref()
                .map_or(tab.cwd.as_str(), |worktree| worktree.path.as_str());
            if folder.is_empty() {
                continue;
            }
            if let Some(path) = &tab.session_path {
                covered.insert((computer.clone(), path.clone()));
            }
            let state = SessionState::of(
                tab.status,
                tab.busy || tab.resuming,
                super::super::text::waits(tab),
            );
            entries.push(Entry {
                session: saved_id_of_path(tab.session_path.as_deref())
                    .unwrap_or_else(|| tab.tab_id.clone()),
                tab: Some(tab.tab_id.clone()),
                // This computer's own tab says whether it is hidden; a paired host's needs its list to vouch.
                title: if computer != LOCAL && !vouched(&computer, tab.session_path.as_deref()) {
                    String::new()
                } else if tab.title.is_empty() {
                    tab.task.clone().unwrap_or_default()
                } else {
                    tab.title.clone()
                },
                state: state_name(state),
                modified: modified_of(&computer, tab.session_path.as_deref()),
                live: tab.status.is_up() || state == SessionState::Starting,
                bot: tab.bot_chat_id.is_some(),
                agent: parent_of(tab),
                worktree: tab.worktree.clone(),
                folder: folder.to_owned(),
                computer,
            });
        }
        for computer in &computers {
            let id = computer.as_ref().map_or(LOCAL, |device| device.id.as_str());
            for (summary, _) in self.open_elsewhere(&state, tabs, Some(computer)) {
                let key = (id.to_owned(), summary.session_path.clone());
                if summary.cwd.is_empty()
                    || !shown(id, Some(&summary.session_path))
                    || !covered.insert(key)
                {
                    continue;
                }
                let running = summary.status == TabStatus::Running;
                let state = SessionState::of(summary.status, running, summary.ask.is_some());
                entries.push(Entry {
                    computer: id.to_owned(),
                    folder: summary.cwd.clone(),
                    session: summary
                        .session_id
                        .clone()
                        .or_else(|| saved_id_of_path(Some(&summary.session_path)))
                        .unwrap_or_else(|| summary.tab_id.clone()),
                    tab: None,
                    title: if vouched(id, Some(&summary.session_path)) {
                        summary
                            .title
                            .clone()
                            .filter(|title| !title.is_empty())
                            .or_else(|| summary.auto_title.clone())
                            .unwrap_or_default()
                    } else {
                        String::new()
                    },
                    state: state_name(state),
                    modified: modified_of(id, Some(&summary.session_path)),
                    live: true,
                    bot: false,
                    agent: false,
                    worktree: None,
                });
            }
        }
        for ((computer, path), row) in &saved {
            if covered.contains(&(computer.clone(), path.clone())) || row.cwd.is_empty() {
                continue;
            }
            entries.push(Entry {
                computer: computer.clone(),
                folder: row.cwd.clone(),
                session: row.id.clone(),
                tab: row.tab_id.clone(),
                title: super::super::text::stored_title(row),
                state: "saved",
                modified: parse_iso(&row.modified),
                live: false,
                bot: row.bot_chat_id.is_some(),
                agent: false,
                worktree: None,
            });
        }

        // One row per computer and folder.
        let mut groups: BTreeMap<(String, String), Vec<Entry>> = BTreeMap::new();
        for entry in entries {
            let key = (entry.computer.clone(), path_key(&entry.folder));
            groups.entry(key).or_default().push(entry);
        }
        // Each group's folder as written by its newest session.
        let shown_folder = |entries: &[Entry]| {
            entries
                .iter()
                .min_by(|a, b| newest_first(a, b, now))
                .map_or_else(String::new, |entry| display_path(&entry.folder))
        };
        let local_folders: Vec<String> = groups
            .iter()
            .filter(|((computer, _), entries)| {
                computer == LOCAL && entries.iter().all(|entry| entry.worktree.is_none())
            })
            .map(|(_, entries)| shown_folder(entries))
            .filter(|folder| std::path::Path::new(folder).is_dir())
            .collect();
        let origins = if local_folders.is_empty() {
            Map::new()
        } else {
            tokio::time::timeout(
                ORIGINS_TIMEOUT,
                crate::git::project::project_origins(local_folders),
            )
            .await
            .unwrap_or_default()
        };
        let names: HashMap<&str, &str> = computers
            .iter()
            .flatten()
            .map(|device| (device.id.as_str(), device.name.as_str()))
            .collect();
        let bots: Vec<(String, String)> = self
            .bots()
            .all()
            .iter()
            .map(|bot| (path_key(&bot.folder), bot.name.clone()))
            .collect();
        let repo_filter = args
            .folder
            .as_deref()
            .filter(|folder| !folder.is_empty())
            .map(str::to_lowercase);

        let mut rows: Vec<(Option<f64>, Value)> = Vec::new();
        for ((computer, key), mut entries) in groups {
            let folder = shown_folder(&entries);
            entries.sort_by(|a, b| newest_first(a, b, now));
            let last = entries
                .iter()
                .filter_map(|entry| entry.activity(now))
                .fold(None, |most: Option<f64>, at| {
                    Some(most.map_or(at, |most| most.max(at)))
                });
            if let Some(since) = since
                && last.is_none_or(|last| last < now - since)
            {
                continue;
            }
            let worktree = entries.iter().find_map(|entry| entry.worktree.clone());
            let origin = origins.get(&folder).filter(|origin| origin.is_object());
            let (repo, repo_root, branch, kind, name) = match (&worktree, origin) {
                (Some(worktree), _) => (
                    base_name(&worktree.base_cwd).to_owned(),
                    Some(worktree.base_cwd.clone()),
                    Some(worktree.branch.clone()),
                    "worktree",
                    Some(if worktree.name.is_empty() {
                        base_name(&worktree.path).to_owned()
                    } else {
                        worktree.name.clone()
                    }),
                ),
                (None, Some(origin)) => {
                    let linked = origin.get("worktree").filter(|tree| tree.is_object());
                    (
                        origin["project"]
                            .as_str()
                            .unwrap_or(base_name(&folder))
                            .to_owned(),
                        origin["root"].as_str().map(str::to_owned),
                        linked
                            .and_then(|tree| tree["branch"].as_str())
                            .map(str::to_owned),
                        if linked.is_some() {
                            "worktree"
                        } else {
                            "checkout"
                        },
                        linked.map(|_| base_name(&folder).to_owned()),
                    )
                }
                (None, None) => (base_name(&folder).to_owned(), None, None, "folder", None),
            };
            if let Some(filter) = &repo_filter {
                let hit = [
                    Some(folder.as_str()),
                    Some(repo.as_str()),
                    repo_root.as_deref(),
                    branch.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|text| text.to_lowercase().contains(filter.as_str()));
                if !hit {
                    continue;
                }
            }
            let bot = bots
                .iter()
                .find(|(bot_folder, _)| computer == LOCAL && *bot_folder == key)
                .map(|(_, name)| name.clone());
            let owner = if let Some(name) = bot {
                json!({ "kind": "bot", "name": name })
            } else if entries.iter().any(|entry| entry.bot) {
                json!({ "kind": "bot" })
            } else if entries.iter().any(|entry| entry.agent) {
                json!({ "kind": "agent" })
            } else {
                json!({ "kind": "user" })
            };
            let latest = entries.first().map(|entry| {
                json!({
                    "session": entry.session,
                    "tab": entry.tab,
                    "title": entry.title,
                    "state": entry.state,
                })
            });
            let sessions: Vec<Value> = entries
                .iter()
                .map(|entry| {
                    json!({
                        "session": entry.session,
                        "tab": entry.tab,
                        "title": entry.title,
                        "state": entry.state,
                        "lastActivity": entry.activity(now).map(iso_ms),
                    })
                })
                .collect();
            let device_name = if computer == LOCAL {
                "this computer".to_owned()
            } else {
                names
                    .get(computer.as_str())
                    .map_or_else(|| computer.clone(), |name| (*name).to_owned())
            };
            rows.push((
                last,
                json!({
                    "address": format!("{computer}:{folder}"),
                    "device": computer,
                    "deviceName": device_name,
                    "path": folder,
                    "kind": kind,
                    "name": name,
                    "repo": repo,
                    "repoRoot": repo_root,
                    "branch": branch,
                    "owner": owner,
                    "latest": latest,
                    "lastActivity": last.map(iso_ms),
                    "ageSeconds": last.map(|last| ((now - last).max(0.0) / 1000.0).floor()),
                    "sessions": sessions,
                }),
            ));
        }
        if let Some(select) = args
            .select
            .as_deref()
            .map(str::trim)
            .filter(|select| !select.is_empty())
        {
            rows = selects(rows, select);
        }
        rows.sort_by(|a, b| b.0.unwrap_or(f64::MIN).total_cmp(&a.0.unwrap_or(f64::MIN)));
        let total = rows.len();
        let limit = args.limit.unwrap_or(super::super::text::LIST_DEFAULT_ROWS);
        let shown: Vec<Value> = rows.into_iter().take(limit).map(|(_, row)| row).collect();
        super::emit_sessions(
            shown
                .iter()
                .flat_map(|row| row["sessions"].as_array().into_iter().flatten())
                .filter_map(|entry| Some((entry["session"].as_str()?, entry["state"].as_str()?))),
        )?;
        let mut notices: Vec<String> = reached
            .iter()
            .filter_map(|reach| reach.notice.clone())
            .collect();
        if total > shown.len() {
            notices.push(format!(
                "{} more; narrow with since, device or folder, or raise limit.",
                total - shown.len()
            ));
        }
        let devices: Vec<Value> = reached
            .iter()
            .map(|reach| match &reach.device {
                None => json!({ "id": LOCAL, "name": "this computer", "state": "online", "listed": reach.stored.is_some() }),
                Some(device) => json!({
                    "id": device.id,
                    "name": device.name,
                    "state": device.state.as_str(),
                    "listed": reach.stored.is_some(),
                }),
            })
            .collect();
        let answer = json!({
            "kind": "momo.worktrees/1",
            "generatedAt": iso_ms(now),
            "since": args.since,
            "select": args.select,
            "total": total,
            "shown": shown.len(),
            "truncated": total > shown.len(),
            "partial": reached.iter().any(|reach| reach.stored.is_none()),
            "devices": devices,
            "notices": notices,
            "worktrees": shown,
        });
        Ok(answer.to_string())
    }

    /// A computer's saved sessions, or the notice that says why they are missing. A device that is not online is
    /// not waited for: a listing never holds on a link (its open tabs here are still listed).
    async fn reach_stored(&self, device: Option<ControlDevice>) -> Reach {
        let Some(device) = device else {
            return match self.host.stored(None, None).await {
                Ok(rows) => Reach {
                    device: None,
                    stored: Some(rows),
                    notice: None,
                },
                Err(error) => Reach {
                    device: None,
                    stored: None,
                    notice: Some(format!(
                        "This computer's saved sessions could not be read ({}): partial result.",
                        error.message()
                    )),
                },
            };
        };
        if device.state != DeviceState::Online {
            let notice = format!(
                "{} ({}) is {}: its checkouts are not listed (partial result).",
                device.name,
                device.id,
                device.state.as_str()
            );
            return Reach {
                device: Some(device),
                stored: None,
                notice: Some(notice),
            };
        }
        match self.host.stored(Some(&device.id), None).await {
            Ok(rows) => Reach {
                device: Some(device),
                stored: Some(rows),
                notice: None,
            },
            Err(error) => {
                let notice = format!(
                    "{} ({}) did not answer ({}): partial result.",
                    device.name,
                    device.id,
                    error.message()
                );
                Reach {
                    device: Some(device),
                    stored: None,
                    notice: Some(notice),
                }
            }
        }
    }
}
