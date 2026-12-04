//! `momo_sessions` with scope `worktrees` (`momo worktree ps`): every checkout sessions run in, on this computer and
//! on each paired device, one row per computer and folder, newest activity first. Read-only: it reads main's
//! snapshot (open tabs, summaries), the saved-session index of each computer that answers, and, for this computer's
//! folders, the git origin cache the sidebar fills (`git::project::project_origins`); it never focuses, opens or
//! wakes a tab. Rows of computers that did not answer are missing, and the answer says so (`partial`, `notices`).
//!
//! Each row's `address` is `<computer>:<path>` (`local` for this computer, else the paired device's id), so two
//! computers with the same folder never share one; the CLI's `worktree show` resolves a selector against these rows.

use std::collections::{BTreeMap, HashMap};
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

/// A folder as a grouping key: the same folder with or without a trailing separator is one row.
fn folder_key(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() { path } else { trimmed }
}

fn base_name(path: &str) -> &str {
    folder_key(path)
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(path)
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

        // The saved sessions by computer and file: their time, and the rows no tab or summary covers.
        let mut saved: HashMap<(String, String), &StoredSession> = HashMap::new();
        for reach in &reached {
            for row in reach.stored.iter().flatten() {
                if !row.hidden {
                    saved.insert((computer_of(row.device.as_deref()), row.path.clone()), row);
                }
            }
        }
        let modified_of = |computer: &str, path: Option<&str>| {
            path.and_then(|path| saved.get(&(computer.to_owned(), path.to_owned())))
                .and_then(|row| parse_iso(&row.modified))
        };

        let mut entries: Vec<Entry> = Vec::new();
        let mut covered: std::collections::HashSet<(String, String)> = Default::default();
        for tab in tabs.iter().filter(|tab| !tab.hidden) {
            let computer = computer_of(tab.device.as_deref());
            if !wanted(&computer) {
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
                title: if tab.title.is_empty() {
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
                if summary.cwd.is_empty() || !covered.insert(key) {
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
                    title: summary
                        .title
                        .clone()
                        .filter(|title| !title.is_empty())
                        .or_else(|| summary.auto_title.clone())
                        .unwrap_or_default(),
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
            let key = (entry.computer.clone(), folder_key(&entry.folder).to_owned());
            groups.entry(key).or_default().push(entry);
        }
        let local_folders: Vec<String> = groups
            .iter()
            .filter(|((computer, _), entries)| {
                computer == LOCAL && entries.iter().all(|entry| entry.worktree.is_none())
            })
            .map(|((_, folder), _)| folder.clone())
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
            .map(|bot| (folder_key(&bot.folder).to_owned(), bot.name.clone()))
            .collect();
        let repo_filter = args
            .folder
            .as_deref()
            .filter(|folder| !folder.is_empty())
            .map(str::to_lowercase);

        let mut rows: Vec<(Option<f64>, Value)> = Vec::new();
        for ((computer, folder), mut entries) in groups {
            entries.sort_by(|a, b| {
                b.activity(now)
                    .unwrap_or(f64::MIN)
                    .total_cmp(&a.activity(now).unwrap_or(f64::MIN))
            });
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
                .find(|(bot_folder, _)| computer == LOCAL && *bot_folder == folder)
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
        rows.sort_by(|a, b| b.0.unwrap_or(f64::MIN).total_cmp(&a.0.unwrap_or(f64::MIN)));
        let total = rows.len();
        let limit = args.limit.unwrap_or(super::super::text::LIST_DEFAULT_ROWS);
        let shown: Vec<Value> = rows.into_iter().take(limit).map(|(_, row)| row).collect();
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
                "{} ({}) is {}: its saved sessions are not listed (partial result); its tabs open here still are.",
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
