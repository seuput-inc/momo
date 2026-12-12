//! What each workspace and each chat holds in memory, the app's own processes and what closed sessions left
//! (`procs.workspaceFootprints`; Orca's resource usage snapshot, `src/main/memory/collector.ts` and
//! `memory-snapshot-buckets.ts` at d75eb51c, MIT; adapted to Momo's session tags). Read only.
//!
//! One scan, then: every live session's processes by its tag (`accounting.rs`), each session placed in the workspace
//! whose folder holds its cwd (the deepest one named; a cwd in none of them is a workspace of its own), the processes
//! that carry a tag no live session holds under "closed sessions", and the app's own processes (`appPid` and what it
//! started that carries no tag: the shell, its web views, main, the core). On macOS every counted process reads its
//! `phys_footprint` (`sys::footprint`), as the memory watch does; elsewhere the scan's resident bytes (Windows: the
//! working set). Each read adds a point to the series (`memory/series.rs`) and answers the points kept.

use crate::relock::Relock;
pub use crate::stock::pty_registry::PtyUse;
use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::accounting::{
    OrphanGroup, SessionFootprint, SessionMeta, TrackedProcess, aggregate, sum_rates,
};
use super::{
    Row, SESSION_TAG_ENV, STOCK_WORKER_ARG, begot, check_env, check_tag, children_by_parent,
    cpu_ns, scan,
};
use crate::memory::series::series;
use crate::server::{Call, Fault, Reply};

const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// A workspace main names: a worktree or a project folder.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceMeta {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeTab {
    tab_id: String,
    cwd: Option<String>,
    session_path: Option<String>,
    label: String,
    pid: Option<u32>,
    backend: Option<crate::agent::BackendId>,
    #[serde(alias = "botChatId")]
    bot_id: Option<String>,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    alive: bool,
    /// The lane its sidecar runs now (`SidecarManager`'s lane id, a new one on each reopen): the key a provider CLI
    /// backend registers its children under (`live_cli`), not the tab id.
    #[serde(default)]
    lane_tab: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Params {
    #[serde(default)]
    env: Option<String>,
    #[serde(default)]
    sessions: Vec<SessionMeta>,
    #[serde(default)]
    workspaces: Vec<WorkspaceMeta>,
    /// The process the app runs as (the shell, else main): it and what it started without a tag are the app's.
    #[serde(default)]
    app_pid: Option<u32>,
    host: Option<String>,
    control_port: Option<u64>,
    #[serde(default)]
    tabs: Vec<RuntimeTab>,
    #[serde(default)]
    owned: Option<HashSet<String>>,
    #[serde(default)]
    top_per_session: Option<usize>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUse {
    #[serde(flatten)]
    pub footprint: SessionFootprint,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUse {
    pub cpu_percent: Option<f64>,
    pub bot_id: Option<String>,
    /// The workspace's folder as main named it, or the session's cwd for one in no named workspace.
    pub path: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
    /// Main named it; false for a cwd in no named workspace.
    pub known: bool,
    pub bytes: u64,
    pub cpu_ms: u64,
    pub process_count: usize,
    pub sessions: Vec<SessionUse>,
    pub terminals: Vec<usize>,
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUse {
    pub cpu_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub bytes: u64,
    pub process_count: usize,
    pub top_processes: Vec<TrackedProcess>,
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedUse {
    pub cpu_percent: Option<f64>,
    pub bytes: u64,
    pub process_count: usize,
    pub groups: Vec<OrphanGroup>,
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceReport {
    pub system_bytes: Option<u64>,
    /// The machine's memory not in use: its total less what its own monitor counts in use (`memory::in_use`), and
    /// never more than the total less what Momo holds, so Momo's share is never larger than the machine's use.
    pub available_bytes: Option<u64>,
    /// The machine's logical processors: a process's `cpu_percent` is of one of them, the machine's whole is this many
    /// hundred percent.
    pub cpu_cores: Option<u32>,
    pub ptys: Vec<PtyUse>,
    pub terminal_bytes: u64,
    pub agent_bytes: u64,
    pub groups: Vec<Group>,
    pub sampled_at_ms: u64,
    /// The three disjoint tracked buckets. Physical RAM is reported separately.
    pub total_bytes: u64,
    pub workspaces: Vec<WorkspaceUse>,
    pub app: AppUse,
    pub closed: ClosedUse,
    pub history: Vec<u64>,
    /// The scan and attribution's wall time.
    pub ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    key: String,
    name: String,
    bots: bool,
    bytes: u64,
    cpu_percent: Option<f64>,
    workspaces: Vec<usize>,
}

impl WorkspaceReport {
    /// Same summary as shared/machine-resources.ts on the device link. An unsampled CPU stays unknown.
    pub fn machine(&self, detail: bool) -> serde_json::Value {
        let cpu = sum_rates(
            [self.app.cpu_percent, self.closed.cpu_percent]
                .into_iter()
                .chain(self.workspaces.iter().map(|w| w.cpu_percent)),
        );
        let sessions: usize = self.workspaces.iter().map(|w| w.sessions.len()).sum();
        let mut row = serde_json::json!({
            "sampledAtMs": self.sampled_at_ms, "cpuPercent": cpu, "momoBytes": self.total_bytes,
            "systemBytes": self.system_bytes, "availableBytes": self.available_bytes,
            "cpuCores": self.cpu_cores, "sessions": sessions,
        });
        if detail {
            row["usage"] = serde_json::json!(self);
        }
        row
    }
}

/// Close the exact incarnation the person saw, on the bound desktop worker only.
pub(super) async fn close_pty(id: &str, incarnation: &str) -> Result<(), Fault> {
    let Some((host, events)) = crate::stock::desktop()
        .filter(|(host, _)| crate::stock::pty_registry::matches(host, id, incarnation))
    else {
        return Err(Fault::new(
            "terminal_changed",
            "Terminal ended or restarted",
        ));
    };
    crate::stock::request_in_process(
        &events,
        host,
        "terminal.closeResource",
        &serde_json::json!({"id":id,"incarnation":incarnation}),
        std::time::Duration::from_secs(10),
    )
    .await?;
    Ok(())
}

/// A folder as compared: on Windows case and slashes do not matter.
fn normalized(path: &str, windows: bool) -> String {
    let mut path = if windows {
        path.replace('\\', "/").to_lowercase()
    } else {
        path.to_owned()
    };
    while path.len() > 1
        && path.ends_with('/')
        && !(windows && path.len() == 3 && path.ends_with(":/"))
    {
        path.pop();
    }
    path
}

/// The deepest named workspace whose folder is `cwd` or holds it.
pub fn owning_workspace(cwd: &str, workspaces: &[WorkspaceMeta], windows: bool) -> Option<usize> {
    let cwd = normalized(cwd, windows);
    let mut best: Option<(usize, usize)> = None;
    for (index, workspace) in workspaces.iter().enumerate() {
        let folder = normalized(&workspace.path, windows);
        if folder.is_empty() {
            continue;
        }
        let holds = cwd == folder
            || (cwd.starts_with(&folder)
                && (folder.ends_with('/') || cwd.as_bytes().get(folder.len()) == Some(&b'/')));
        if holds && best.is_none_or(|(_, length)| folder.len() > length) {
            best = Some((index, folder.len()));
        }
    }
    best.map(|(index, _)| index)
}

fn base_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .to_owned()
}

/// The app's processes: `app_pid`, the processes the system started for it (`Row::adopted`: on macOS its web view's
/// services) and, below them, every process that carries no tag (a tagged one is a session's, and so is what it
/// started).
fn app_rows(rows: &[Row], app_pid: Option<u32>) -> Vec<usize> {
    let Some(app_pid) = app_pid else {
        return Vec::new();
    };
    let Some(root) = rows.iter().position(|row| row.pid == app_pid) else {
        return Vec::new();
    };
    if rows[root].tag.is_some() {
        return Vec::new();
    }
    let children = children_by_parent(rows);
    let mut found = vec![root];
    let mut seen: HashSet<u32> = HashSet::from([app_pid]);
    for (index, row) in rows.iter().enumerate() {
        if row.adopted && row.tag.is_none() && seen.insert(row.pid) {
            found.push(index);
        }
    }
    let mut queue: VecDeque<usize> = found.iter().copied().collect();
    while let Some(index) = queue.pop_front() {
        let parent = &rows[index];
        for &child in children.get(&parent.pid).into_iter().flatten() {
            let row = &rows[child];
            if row.tag.is_some() || !begot(parent, row) || !seen.insert(row.pid) {
                continue;
            }
            found.push(child);
            queue.push_back(child);
        }
    }
    found
}

/// The bytes a counted process holds: on macOS its footprint when this user may read it.
#[cfg(target_os = "macos")]
fn counted_bytes(rows: &mut [Row], indices: impl Iterator<Item = usize>) {
    for index in indices {
        if let Some(bytes) = crate::sys::footprint(rows[index].pid) {
            rows[index].bytes = bytes;
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn counted_bytes(_rows: &mut [Row], _indices: impl Iterator<Item = usize>) {}

/// The report from one scan's rows, without the series (`history` left empty).
#[allow(clippy::too_many_arguments)]
fn attribute(
    rows: &[Row],
    cpu_ms: &[Option<u64>],
    sessions: &[SessionMeta],
    ptys: Vec<PtyUse>,
    workspaces: &[WorkspaceMeta],
    app_pid: Option<u32>,
    me_pid: u32,
    windows: bool,
    top_per_session: usize,
    sampled_at_ms: u64,
) -> WorkspaceReport {
    let report = aggregate(
        rows,
        cpu_ms,
        sessions,
        me_pid,
        Some(STOCK_WORKER_ARG),
        windows,
        true,
        None,
        top_per_session,
        sampled_at_ms,
    );
    let mut buckets: Vec<WorkspaceUse> = Vec::new();
    let mut by_key = HashMap::new();
    let mut bucket_index = |cwd: &str,
                            bot_id: &Option<String>,
                            bot_name: Option<&str>,
                            buckets: &mut Vec<WorkspaceUse>| {
        let (key, path, name, repo, repo_name, known) =
            match owning_workspace(cwd, workspaces, windows) {
                Some(index) => {
                    let workspace = &workspaces[index];
                    (
                        format!("w{index}"),
                        workspace.path.clone(),
                        workspace
                            .name
                            .clone()
                            .unwrap_or_else(|| base_name(&workspace.path)),
                        workspace.repo.clone(),
                        workspace.repo_name.clone(),
                        true,
                    )
                }
                None => (
                    format!("c{}", normalized(cwd, windows)),
                    cwd.to_owned(),
                    if cwd.is_empty() {
                        String::new()
                    } else {
                        base_name(cwd)
                    },
                    None,
                    None,
                    false,
                ),
            };
        let key = if let Some(bot) = bot_id {
            (String::new(), Some(bot.clone()))
        } else {
            (key, None)
        };
        *by_key.entry(key).or_insert_with(|| {
            buckets.push(WorkspaceUse {
                cpu_percent: None,
                bot_id: bot_id.clone(),
                path,
                name: bot_name.map(str::to_owned).unwrap_or(name),
                repo,
                repo_name,
                known: known && bot_id.is_none(),
                bytes: 0,
                cpu_ms: 0,
                process_count: 0,
                sessions: Vec::new(),
                terminals: Vec::new(),
                history: Vec::new(),
            });
            buckets.len() - 1
        })
    };
    for footprint in report.sessions {
        let index = bucket_index(
            footprint.cwd.as_deref().unwrap_or(""),
            &footprint.bot_id,
            footprint.bot_name.as_deref(),
            &mut buckets,
        );
        let bucket = &mut buckets[index];
        bucket.cpu_percent = sum_rates([bucket.cpu_percent, footprint.cpu_percent].into_iter());
        bucket.bytes = bucket.bytes.saturating_add(footprint.total_bytes);
        bucket.cpu_ms = bucket.cpu_ms.saturating_add(footprint.total_cpu_ms);
        bucket.process_count += footprint.process_count;
        bucket.sessions.push(SessionUse {
            footprint,
            quiet: false,
            history: Vec::new(),
        });
    }
    for (pty_index, pty) in ptys.iter().enumerate() {
        let index = bucket_index(
            pty.workspace.as_deref().unwrap_or(&pty.cwd),
            &None,
            None,
            &mut buckets,
        );
        let bucket = &mut buckets[index];
        bucket.bytes += pty.bytes;
        bucket.cpu_percent = sum_rates([bucket.cpu_percent, pty.cpu_percent].into_iter());
        bucket.process_count += pty.process_count;
        bucket.terminals.push(pty_index);
    }
    buckets.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));

    let app_indices = app_rows(rows, app_pid);
    let mut app_processes: Vec<TrackedProcess> = app_indices
        .iter()
        .map(|&index| {
            let row = &rows[index];
            TrackedProcess {
                cpu_percent: row.rate,
                pid: row.pid,
                ppid: row.ppid,
                name: row.name.clone(),
                bytes: row.bytes,
                cpu_ms: cpu_ms[index],
                started_ms: row.started_ms,
                omp: false,
                stock: false,
            }
        })
        .collect();
    let app_rate = sum_rates(app_processes.iter().map(|p| p.cpu_percent));
    let app_bytes = app_processes.iter().map(|p| p.bytes).sum();
    let app_count = app_processes.len();
    app_processes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.pid.cmp(&b.pid)));

    let terminal_bytes = ptys.iter().map(|p| p.bytes).sum();
    let total_bytes = report
        .total_session_bytes
        .saturating_add(report.total_orphan_bytes)
        .saturating_add(app_bytes)
        .saturating_add(terminal_bytes);
    let mut groups: Vec<Group> = Vec::new();
    let mut by_repo = HashMap::new();
    for (index, workspace) in buckets.iter().enumerate() {
        let bots = workspace.bot_id.is_some();
        let key = if bots {
            String::new()
        } else {
            workspace
                .repo
                .clone()
                .unwrap_or_else(|| workspace.path.clone())
        };
        let at = *by_repo.entry((bots, key.clone())).or_insert_with(|| {
            groups.push(Group {
                key: key.clone(),
                name: workspace
                    .repo_name
                    .clone()
                    .unwrap_or_else(|| base_name(&key)),
                bots,
                bytes: 0,
                cpu_percent: None,
                workspaces: Vec::new(),
            });
            groups.len() - 1
        });
        let group = &mut groups[at];
        group.workspaces.push(index);
        group.bytes += workspace.bytes;
        group.cpu_percent = sum_rates([group.cpu_percent, workspace.cpu_percent].into_iter());
    }
    WorkspaceReport {
        groups,
        ptys,
        system_bytes: None,
        available_bytes: None,
        cpu_cores: None,
        terminal_bytes,
        agent_bytes: report.total_session_bytes + report.total_orphan_bytes,
        sampled_at_ms,
        total_bytes,
        workspaces: buckets,
        app: AppUse {
            cpu_percent: app_rate,
            pid: app_pid,
            bytes: app_bytes,
            process_count: app_count,
            top_processes: app_processes,
            history: Vec::new(),
        },
        closed: ClosedUse {
            cpu_percent: sum_rates(
                rows.iter()
                    .filter(|r| {
                        r.tag
                            .as_ref()
                            .is_some_and(|tag| !sessions.iter().any(|s| &s.tag == tag))
                    })
                    .map(|r| r.rate),
            ),
            bytes: report.total_orphan_bytes,
            process_count: report.orphan_process_count,
            groups: report.orphans,
            history: Vec::new(),
        },
        history: Vec::new(),
        ms: 0,
    }
}

/// Adds this read to the series and fills every `history` from it.
fn with_history(mut report: WorkspaceReport) -> WorkspaceReport {
    let now = report.sampled_at_ms;
    let mut kept = series();
    kept.record("total", report.total_bytes, now);
    kept.record("app", report.app.bytes, now);
    kept.record("closed", report.closed.bytes, now);
    let workspace_key = |w: &WorkspaceUse| match &w.bot_id {
        Some(id) => format!("bot:{id}"),
        None => format!("ws:{}", w.path),
    };
    for workspace in &mut report.workspaces {
        let key = workspace_key(workspace);
        kept.record(&key, workspace.bytes, now);
        for session in &mut workspace.sessions {
            let key = format!("s:{}", session.footprint.tag);
            kept.record(&key, session.footprint.total_bytes, now);
        }
    }
    report.history = kept.read("total", now);
    report.app.history = kept.read("app", now);
    report.closed.history = kept.read("closed", now);
    for workspace in &mut report.workspaces {
        workspace.history = kept.read(&workspace_key(workspace), now);
        for session in &mut workspace.sessions {
            session.history = kept.read(&format!("s:{}", session.footprint.tag), now);
        }
    }
    report
}

type Counters = HashMap<(u32, u64), u64>;

/// The CPU counters a read with no earlier sample of a process measures over itself: short enough for a popover's
/// first paint, long enough for a busy process to show.
const FIRST_SAMPLE: std::time::Duration = std::time::Duration::from_millis(250);
/// An earlier sample older than this says what a process averaged since then, not what it uses now: such a read measures
/// over its own sample as the first one does.
const STALE_SAMPLE: std::time::Duration = std::time::Duration::from_secs(10);

fn delta(before: u64, after: u64, wall: std::time::Duration) -> Option<f64> {
    let used = after.checked_sub(before)?;
    (!wall.is_zero()).then(|| 100.0 * used as f64 / wall.as_nanos() as f64)
}

/// Each process's share of one core between two samples of its counters, for the processes both saw.
fn rates_between(
    before: &Counters,
    before_at: std::time::Instant,
    after: &Counters,
    after_at: std::time::Instant,
) -> HashMap<(u32, u64), f64> {
    let wall = after_at.saturating_duration_since(before_at);
    after
        .iter()
        .filter_map(|(id, now)| Some((*id, delta(*before.get(id)?, *now, wall)?)))
        .collect()
}

/// Keeps `sample` as the last read's, and gives back the one it replaces when that one measures: neither stale nor
/// taken less than [`FIRST_SAMPLE`] before (two windows reading at once, where a busy process's counter barely moved and
/// read as idle). Every read shares it, whichever window or page asked.
fn remember(sample: &Counters, at: std::time::Instant) -> Option<(std::time::Instant, Counters)> {
    use std::sync::{LazyLock, Mutex};
    static LAST: LazyLock<Mutex<Option<(std::time::Instant, Counters)>>> =
        LazyLock::new(Default::default);
    let mut last = LAST.relock();
    last.replace((at, sample.clone())).filter(|(then, _)| {
        (FIRST_SAMPLE..=STALE_SAMPLE).contains(&at.saturating_duration_since(*then))
    })
}

/// The share of one core each counted process uses now: since the last read's sample where that one saw it, else over
/// [`FIRST_SAMPLE`] of this read's own. Measuring only against an earlier read left the first read, and every read of a
/// page that does not poll (a hidden window), with no CPU at all: the Resources popover showed "—" for every row while
/// its memory filled in (v0.7.4).
async fn cpu_rates(
    rows: &[Row],
    counted: &HashSet<usize>,
    sample: &Counters,
    scope: &crate::server::Scope,
) -> Result<HashMap<(u32, u64), f64>, Fault> {
    let sampled_at = std::time::Instant::now();
    let mut rates = remember(sample, sampled_at)
        .map(|(at, before)| rates_between(&before, at, sample, sampled_at))
        .unwrap_or_default();
    let key = |row: &Row| row.started_ms.map(|birth| (row.pid, birth));
    let unmeasured: Vec<usize> = counted
        .iter()
        .copied()
        .filter(|&i| {
            key(&rows[i]).is_some_and(|id| sample.contains_key(&id) && !rates.contains_key(&id))
        })
        .collect();
    if unmeasured.is_empty() {
        return Ok(rates);
    }
    tokio::time::sleep(FIRST_SAMPLE).await;
    if scope.cancelled() {
        return Err(Fault::cancelled());
    }
    let again: Counters = unmeasured
        .iter()
        .filter_map(|&i| Some((key(&rows[i])?, cpu_ns(&rows[i])?)))
        .collect();
    rates.extend(rates_between(
        sample,
        sampled_at,
        &again,
        std::time::Instant::now(),
    ));
    Ok(rates)
}

/// The running omp identifies a tagged session first. A session without a matching pid can still
/// belong to an open tab by its saved file.
fn name_sessions(sessions: &mut [SessionMeta], tabs: &[RuntimeTab]) {
    for session in sessions {
        let tab = session
            .omp_pid
            .and_then(|pid| tabs.iter().find(|tab| tab.pid == Some(pid)))
            .or_else(|| {
                session
                    .session_path
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|path| {
                        tabs.iter()
                            .find(|tab| tab.session_path.as_deref() == Some(path))
                    })
            });
        if let Some(tab) = tab {
            session.tab_id = Some(tab.tab_id.clone());
            session.label = Some(tab.label.clone());
            session.backend = tab.backend;
            if let Some(bot) = tab.bot_id.as_ref().filter(|id| !id.is_empty()) {
                session.bot_id = Some(bot.clone());
            }
        }
    }
}

/// A live tab of another backend (a provider CLI such as `claude`, `codex` or `agy acp`, a Direct API tab) carries no
/// omp session tag: it becomes a session of its own, rooted at the process its lane started, so a window with no omp
/// tab at all still lists its agents.
fn add_backend_tabs(params: &mut Params) {
    for tab in &params.tabs {
        if !tab.alive
            || tab
                .backend
                .is_none_or(|b| b == crate::agent::BackendId::Omp)
            || params
                .sessions
                .iter()
                .any(|s| s.tab_id.as_ref() == Some(&tab.tab_id))
        {
            continue;
        }
        params.sessions.push(SessionMeta {
            tag: format!("tab:{}", tab.tab_id),
            tab_id: Some(tab.tab_id.clone()),
            session_path: tab.session_path.clone(),
            cwd: tab.cwd.clone(),
            label: Some(tab.label.clone()),
            omp_pid: tab.pid,
            backend: tab.backend,
            bot_id: tab.bot_id.clone(),
            bot_name: None,
            root_only: true,
        });
    }
}

/// The window's quick terminal's tab key (`SCRATCH_TERMINAL_TAB` of `src/shared/terminal-types.ts`): no session keeps it.
const SCRATCH_TERMINAL_TAB: &str = "~scratch";

/// The tab a local PTY's owner key names: main keys a tab's terminals `<windowId>:<tabId>` (`terminal/ipc.ts`). None for
/// a window's quick terminal (`<windowId>:~scratch`) and a paired device's (`peer:<deviceId>:<tabId>`).
fn owner_tab(owner: &str) -> Option<&str> {
    let (window, tab) = owner.split_once(':')?;
    (!window.is_empty()
        && window.bytes().all(|b| b.is_ascii_digit())
        && !tab.is_empty()
        && tab != SCRATCH_TERMINAL_TAB)
        .then_some(tab)
}

/// Each terminal's tab or session, by its owner key's tab id (or its session file): whether one is open, its name and
/// folder.
fn attach_ptys(ptys: &mut [PtyUse], tabs: &[RuntimeTab], sessions: &[SessionMeta]) {
    for pty in ptys {
        let owner = owner_tab(&pty.owner);
        let tab = owner.and_then(|owner| tabs.iter().find(|t| t.tab_id == owner));
        let session = sessions.iter().find(|s| {
            (owner.is_some() && s.tab_id.as_deref() == owner)
                || (pty.session.is_some() && s.session_path == pty.session)
        });
        pty.attached = tab.is_some() || session.is_some();
        pty.owner_label = tab
            .map(|t| t.label.clone())
            .or_else(|| session.and_then(|s| s.label.clone()));
        pty.workspace = tab
            .and_then(|t| t.cwd.clone())
            .or_else(|| session.and_then(|s| s.cwd.clone()));
    }
}

/// Local pool tabs take precedence over the externally hosted tabs supplied with the tag ledger.
pub async fn workspace_footprints(
    call: Call,
    local_tabs: serde_json::Value,
) -> Result<Reply, Fault> {
    Reply::json(&measure(call.params()?, local_tabs, call.scope).await?)
}

pub async fn measure(
    mut params: Params,
    local_tabs: serde_json::Value,
    scope: crate::server::Scope,
) -> Result<WorkspaceReport, Fault> {
    let mut tabs: Vec<RuntimeTab> = serde_json::from_value(local_tabs).map_err(Fault::internal)?;
    tabs.append(&mut params.tabs);
    params.tabs = tabs;
    name_sessions(&mut params.sessions, &params.tabs);
    for session in &mut params.sessions {
        check_tag(&session.tag)?;
        // A tagged stock session pre-dating the backend field runs omp (the pool contract).
        session.backend.get_or_insert(crate::agent::BackendId::Omp);
    }
    add_backend_tabs(&mut params);
    if let Some(port) = params.control_port {
        for session in &mut params.sessions {
            let query = crate::hooks::BotQuery {
                bot_id: session.bot_id.as_deref(),
                session_path: session.session_path.as_deref(),
                tab_id: session.tab_id.as_deref(),
                cwd: session.cwd.as_deref(),
            };
            if let Some((id, name)) = crate::hooks::bot_of(port, query) {
                session.bot_id = Some(id);
                session.bot_name = Some(name);
            }
        }
    }
    let ptys = params
        .host
        .as_deref()
        .map(crate::stock::pty_registry::list)
        .unwrap_or_default();
    footprints(params, scope, ptys).await
}

async fn footprints(
    params: Params,
    scope: crate::server::Scope,
    mut ptys: Vec<PtyUse>,
) -> Result<WorkspaceReport, Fault> {
    let started = std::time::Instant::now();
    let env = params.env.as_deref().unwrap_or(SESSION_TAG_ENV);
    check_env(env)?;
    let args_of: HashSet<String> = params.sessions.iter().map(|s| s.tag.clone()).collect();
    let mut rows = scan(
        env,
        params.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
        scope.clone(),
        args_of,
        false,
    )
    .await?;
    // Follow parentage even when a child scrubbed its environment. Explicit PTY handles take
    // precedence over the app tree: these shells belong to the person using the terminal.
    let children = children_by_parent(&rows);
    // A session is rooted at its omp (or the lane's process) and at every provider CLI its tab's lane runs right now:
    // a Claude Code or Antigravity tab starts its CLI per turn, after the lane reported no pid.
    let roots: HashMap<_, _> = params
        .sessions
        .iter()
        .flat_map(|s| {
            let live = s
                .tab_id
                .as_deref()
                .and_then(|id| params.tabs.iter().find(|t| t.tab_id == id))
                .and_then(|t| t.lane_tab.as_deref())
                .map(super::live_cli::of_lane)
                .unwrap_or_default();
            s.omp_pid
                .into_iter()
                .chain(live)
                .map(move |pid| (pid, &s.tag))
        })
        .collect();
    let mut tagged = VecDeque::new();
    for (i, row) in rows.iter_mut().enumerate() {
        if let Some(tag) = roots.get(&row.pid) {
            row.tag = Some((*tag).clone());
        }
        if params.owned.as_ref().is_some_and(|owned| {
            row.tag
                .as_ref()
                .is_some_and(|t| !owned.contains(t) && !params.sessions.iter().any(|s| &s.tag == t))
        }) {
            row.tag = None;
        }
        if row.tag.is_some() {
            tagged.push_back(i);
        }
    }
    while let Some(i) = tagged.pop_front() {
        for &child in children.get(&rows[i].pid).into_iter().flatten() {
            if rows[child].tag.is_none() && begot(&rows[i], &rows[child]) {
                rows[child].tag = rows[i].tag.clone();
                tagged.push_back(child);
            }
        }
    }
    let mut terminal_rows = HashMap::new();
    let terminal_roots: HashMap<_, _> = ptys.iter().enumerate().map(|(i, p)| (p.pid, i)).collect();
    for (root, row) in rows.iter().enumerate() {
        let Some(&terminal) = terminal_roots.get(&row.pid) else {
            continue;
        };
        #[cfg(unix)]
        let cwd = crate::sys::cwd(row.pid);
        #[cfg(windows)]
        let cwd = row
            .process
            .as_ref()
            .and_then(crate::sys::Process::current_directory);
        if let Some(cwd) = cwd {
            ptys[terminal].cwd = cwd;
        }
        let mut queue = VecDeque::from([root]);
        while let Some(i) = queue.pop_front() {
            if terminal_rows.insert(i, terminal).is_some() {
                continue;
            }
            for &child in children.get(&rows[i].pid).into_iter().flatten() {
                if !terminal_roots.contains_key(&rows[child].pid) && begot(&rows[i], &rows[child]) {
                    queue.push_back(child);
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(app) = params.app_pid {
        // Only launchd's children can be services started for the app; the rest are placed by parentage.
        for row in rows
            .iter_mut()
            .filter(|row| row.ppid == 1 && row.pid != app)
        {
            row.adopted = crate::sys::responsible_pid(row.pid) == Some(app);
        }
    }
    let mut counted: HashSet<_> = app_rows(&rows, params.app_pid).into_iter().collect();
    counted.extend(
        (0..rows.len()).filter(|i| rows[*i].tag.is_some() || terminal_rows.contains_key(i)),
    );
    counted_bytes(&mut rows, counted.iter().copied());
    let mut cpu_times = HashMap::new();
    for &i in &counted {
        let row = &mut rows[i];
        #[cfg(target_os = "macos")]
        {
            row.started_ms = crate::sys::started_ms(row.pid);
        }
        if let (Some(birth), Some(ns)) = (row.started_ms, cpu_ns(row)) {
            cpu_times.insert((row.pid, birth), ns);
        }
    }
    let rates = cpu_rates(&rows, &counted, &cpu_times, &scope).await?;
    attach_ptys(&mut ptys, &params.tabs, &params.sessions);
    for (i, row) in rows.iter_mut().enumerate() {
        row.rate = row
            .started_ms
            .and_then(|birth| rates.get(&(row.pid, birth)).copied());
        if let Some(&terminal) = terminal_rows.get(&i) {
            let pty = &mut ptys[terminal];
            pty.process_count += 1;
            pty.bytes += row.bytes;
            pty.cpu_percent = sum_rates([pty.cpu_percent, row.rate].into_iter());
        }
    }
    rows = rows
        .into_iter()
        .enumerate()
        .filter_map(|(i, row)| (!terminal_rows.contains_key(&i)).then_some(row))
        .collect();
    let cpu_ms: Vec<_> = rows
        .iter()
        .map(|row| {
            row.started_ms
                .and_then(|birth| cpu_times.get(&(row.pid, birth)))
                .map(|ns| ns / 1_000_000)
        })
        .collect();
    let top = params.top_per_session.unwrap_or(usize::MAX);
    let report = attribute(
        &rows,
        &cpu_ms,
        &params.sessions,
        ptys,
        &params.workspaces,
        params.app_pid,
        std::process::id(),
        cfg!(windows),
        top,
        crate::clock::now_ms(),
    );
    let mut report = report;
    let quiet: HashSet<_> = params
        .tabs
        .iter()
        .filter(|tab| tab.quiet)
        .map(|tab| tab.tab_id.as_str())
        .collect();
    for session in report
        .workspaces
        .iter_mut()
        .flat_map(|workspace| &mut workspace.sessions)
    {
        session.quiet = session
            .footprint
            .tab_id
            .as_deref()
            .is_some_and(|id| quiet.contains(id));
    }
    // The machine's RAM and what it can still hand out, read now: the summary bar's "other" and "free". A reading
    // that fails leaves both unknown; the processes the scan found still answer.
    let reading = crate::memory::reading(DEFAULT_TIMEOUT_MS, scope)
        .await
        .ok()
        .flatten();
    if let Some(reading) = reading {
        report.system_bytes = Some(reading.total_bytes);
        report.available_bytes = Some(not_in_use(&reading, report.total_bytes));
    }
    report.cpu_cores = std::thread::available_parallelism()
        .ok()
        .and_then(|cores| u32::try_from(cores.get()).ok());
    let mut report = with_history(report);
    report.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(report)
}

/// The memory of `reading`'s machine not in use. Momo's processes count by their footprint, which on macOS holds
/// their compressed and swapped pages at full size, and on Windows and Linux by resident bytes, shared pages once
/// per process; either may add up to more than the machine counts in use. In use is never less than Momo's.
fn not_in_use(reading: &crate::memory::Reading, momo_bytes: u64) -> u64 {
    let used = crate::memory::in_use(reading)
        .max(momo_bytes)
        .min(reading.total_bytes);
    reading.total_bytes - used
}

// Test processes belong to their fixture, including when the test runner itself is a tagged Momo worker.
#[cfg(test)]
const TEST_TAG_ENV: &str = "MOMO_TEST_WORKSPACE_FOOTPRINTS";

/// Reads for the tests of a provider CLI tab's children: this computer's read with one live provider CLI tab, as
/// `pool.memoryTabs` lists it (its own id, the lane its sidecar runs beside it), the test process as the app. Unix
/// only, like the tests that use it (they start a fake CLI from a shell script).
#[cfg(all(test, unix))]
pub mod live_cli_reads {
    use super::*;

    /// The read with the tab `tab` of `provider` (`claude_code`, `antigravity`) whose sidecar runs lane `lane`.
    pub async fn read(tab: &str, lane: &str, provider: &str, folder: &str) -> WorkspaceReport {
        let mut params: Params = serde_json::from_value(serde_json::json!({
            "env": TEST_TAG_ENV,
            "appPid": std::process::id(),
            "tabs": [{"tabId": tab, "laneTab": lane, "cwd": folder, "label": "Chat", "alive": true,
                      "backend": {"kind": "provider_cli", "provider": provider}}],
            "workspaces": [{"path": folder}],
        }))
        .unwrap();
        add_backend_tabs(&mut params);
        footprints(params, crate::server::Scope::detached(), Vec::new())
            .await
            .unwrap()
    }

    /// The chat row of the tab `tab`.
    pub fn chat<'a>(report: &'a WorkspaceReport, tab: &str) -> Option<&'a SessionUse> {
        report
            .workspaces
            .iter()
            .flat_map(|w| &w.sessions)
            .find(|s| s.footprint.tab_id.as_deref() == Some(tab))
    }

    /// Every row that counts `pid`: `chat:<tab id>`, `app`, or a closed session's tag.
    pub fn places(report: &WorkspaceReport, pid: u32) -> Vec<String> {
        let mut places = Vec::new();
        for session in report.workspaces.iter().flat_map(|w| &w.sessions) {
            let found = session
                .footprint
                .top_processes
                .iter()
                .filter(|p| p.pid == pid);
            let tab = session.footprint.tab_id.clone().unwrap_or_default();
            places.extend(found.map(|_| format!("chat:{tab}")));
        }
        let app = report.app.top_processes.iter().filter(|p| p.pid == pid);
        places.extend(app.map(|_| "app".to_owned()));
        for group in &report.closed.groups {
            let found = group.top_processes.iter().filter(|p| p.pid == pid);
            places.extend(found.map(|_| group.tag.clone()));
        }
        places
    }

    /// Reads again until the chat of `tab` counts at least `processes` (a process is found once it has started).
    pub async fn until_counted(
        tab: &str,
        lane: &str,
        provider: &str,
        folder: &str,
        processes: usize,
    ) -> WorkspaceReport {
        for _ in 0..50 {
            let report = read(tab, lane, provider, folder).await;
            if chat(&report, tab).is_some_and(|s| s.footprint.process_count >= processes) {
                return report;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("the chat {tab} never counted {processes} processes");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TAG_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const TAG_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const TAG_C: &str = "cccccccccccccccccccccccccccccccc";
    const TAG_GONE: &str = "dddddddddddddddddddddddddddddddd";

    fn row(pid: u32, ppid: u32, mb: u64, name: &str, tag: Option<&str>) -> Row {
        Row {
            pid,
            ppid,
            bytes: mb << 20,
            started_ms: Some(1_000 + u64::from(pid)),
            name: name.into(),
            tag: tag.map(str::to_owned),
            ..Row::default()
        }
    }

    fn meta(tag: &str, cwd: &str, omp_pid: u32) -> SessionMeta {
        SessionMeta {
            backend: None,
            root_only: false,
            bot_id: None,
            bot_name: None,
            tag: tag.into(),
            tab_id: Some(format!("tab-{omp_pid}")),
            session_path: None,
            cwd: Some(cwd.into()),
            label: Some(format!("chat {omp_pid}")),
            omp_pid: Some(omp_pid),
        }
    }

    fn workspace(path: &str, repo: &str) -> WorkspaceMeta {
        WorkspaceMeta {
            path: path.into(),
            name: None,
            repo: Some(repo.into()),
            repo_name: Some("repo".into()),
        }
    }

    /// Momo never holds more than the machine has in use: the issue #261 popover read `4.3/16 GB` beside `Momo 7.3 GB`.
    #[test]
    fn momo_is_never_more_than_the_machine_uses() {
        let reading = crate::memory::Reading {
            total_bytes: 16 << 30,
            available_bytes: 8 << 30,
            pressure: crate::memory::Pressure::Normal,
            machine: crate::memory::Machine::default(),
        };
        assert_eq!(not_in_use(&reading, 15 << 30), 1 << 30);
        assert_eq!(not_in_use(&reading, 20 << 30), 0);
    }

    #[test]
    fn cpu_uses_elapsed_time_and_keeps_sub_percent_samples() {
        let wall = std::time::Duration::from_secs(2);
        assert_eq!(delta(100_000_000, 110_000_000, wall), Some(0.5));
        assert_eq!(delta(1, 0, wall), None);
        assert_eq!(delta(0, 1, std::time::Duration::ZERO), None);
    }

    #[test]
    fn separates_app_agents_and_terminals_and_groups_bots_by_registered_identity() {
        let mut bot = meta(TAG_A, "/work/chat", 902);
        bot.bot_id = Some("registered-id".into());
        bot.bot_name = Some("Display name".into());
        let rows = [
            row(901, 1, 7, "same-name", None),
            row(902, 901, 11, "same-name", Some(TAG_A)),
        ];
        let pty = serde_json::from_value(serde_json::json!({
            "id": "shell", "incarnation": "live", "pid": 903, "owner": "tab", "title": "shell",
            "shell": "same-name", "cwd": "/work", "bytes": 5 << 20, "cpuPercent": 0.25, "processCount": 1
        })).unwrap();
        let report = attribute(
            &rows,
            &[None; 2],
            &[bot],
            vec![pty],
            &[workspace("/work", "/repo")],
            Some(901),
            901,
            false,
            8,
            0,
        );
        assert_eq!(report.app.bytes, 7 << 20);
        assert_eq!(report.agent_bytes, 11 << 20);
        assert_eq!(report.terminal_bytes, 5 << 20);
        assert_eq!(report.total_bytes, 23 << 20);
        let bots = report.groups.iter().find(|g| g.bots).unwrap();
        let chat = &report.workspaces[bots.workspaces[0]];
        assert_eq!(chat.name, "Display name");
        assert_eq!(chat.sessions[0].footprint.omp_pid, Some(902));
        let repo = report.groups.iter().find(|g| !g.bots).unwrap();
        assert_eq!(repo.cpu_percent, Some(0.25));
        assert_eq!(report.workspaces[repo.workspaces[0]].terminals, [0]);
    }

    #[test]
    fn places_sessions_in_their_deepest_workspace_and_names_the_rest() {
        let rows = vec![
            row(10, 1, 400, "momo-shell", None),
            row(11, 10, 200, "msedgewebview2", None),
            row(12, 10, 90, "momo-core", None),
            // Session A in the main checkout's subfolder, with a dev server.
            row(100, 12, 300, "bun", Some(TAG_A)),
            row(101, 100, 150, "node", Some(TAG_A)),
            // Session B in a linked worktree nested under the main checkout's folder.
            row(200, 12, 250, "bun", Some(TAG_B)),
            // Session C in a folder no workspace names.
            row(300, 12, 120, "bun", Some(TAG_C)),
            // A process a closed session left: its tag is no live session's, its parent gone.
            row(400, 1, 75, "next-server", Some(TAG_GONE)),
            // Somebody else's process: nobody's.
            row(500, 1, 999, "chrome", None),
        ];
        let workspaces = vec![
            workspace("/work/repo", "/work/repo"),
            workspace("/work/repo/.wt/feature", "/work/repo"),
        ];
        let sessions = vec![
            meta(TAG_A, "/work/repo/src", 100),
            meta(TAG_B, "/work/repo/.wt/feature", 200),
            meta(TAG_C, "/tmp/scratch-folder", 300),
        ];
        let cpu = vec![None; rows.len()];
        let report = attribute(
            &rows,
            &cpu,
            &sessions,
            Vec::new(),
            &workspaces,
            Some(10),
            12,
            false,
            8,
            5_000,
        );

        let by_path = |path: &str| report.workspaces.iter().find(|w| w.path == path).unwrap();
        let group = report
            .groups
            .iter()
            .find(|g| g.key == "/work/repo")
            .unwrap();
        assert_eq!(group.workspaces.len(), 2);
        assert_eq!(group.bytes, 700 << 20);
        assert_eq!(report.agent_bytes, 895 << 20);
        let main = by_path("/work/repo");
        assert!(main.known);
        assert_eq!(main.sessions.len(), 1);
        assert_eq!(main.sessions[0].footprint.tag, TAG_A);
        assert_eq!(main.bytes, (300 + 150) << 20);
        assert_eq!(main.process_count, 2);
        assert_eq!(main.name, "repo");

        let feature = by_path("/work/repo/.wt/feature");
        assert_eq!(feature.sessions[0].footprint.tag, TAG_B);
        assert_eq!(feature.name, "feature");
        assert_eq!(feature.repo.as_deref(), Some("/work/repo"));

        let loose = by_path("/tmp/scratch-folder");
        assert!(!loose.known);
        assert_eq!(loose.name, "scratch-folder");

        assert_eq!(report.closed.bytes, 75 << 20);
        assert_eq!(report.closed.process_count, 1);
        assert_eq!(report.closed.groups[0].tag, TAG_GONE);

        // The app: the shell and what it started without a tag; never a session's process or a stranger's.
        assert_eq!(report.app.bytes, (400 + 200 + 90) << 20);
        assert_eq!(report.app.process_count, 3);
        assert!(
            report
                .app
                .top_processes
                .iter()
                .all(|p| p.pid != 100 && p.pid != 500)
        );

        assert_eq!(
            report.total_bytes,
            ((300 + 150 + 250 + 120) + 75 + (400 + 200 + 90)) << 20
        );
        // Largest workspace first.
        assert_eq!(report.workspaces[0].path, "/work/repo");
    }

    #[test]
    fn matches_windows_folders_whatever_their_case_and_slashes() {
        let workspaces = vec![
            workspace(r"C:\Work\Repo", r"C:\Work\Repo"),
            workspace(r"C:\Work\Repo-other", r"C:\Work\Repo-other"),
        ];
        assert_eq!(
            owning_workspace("c:/work/repo/src", &workspaces, true),
            Some(0)
        );
        assert_eq!(
            owning_workspace(r"C:\WORK\REPO\", &workspaces, true),
            Some(0)
        );
        assert_eq!(
            owning_workspace(r"C:\Work\Repo-other\x", &workspaces, true),
            Some(1)
        );
        assert_eq!(owning_workspace(r"C:\Work\Rep", &workspaces, true), None);
        // On POSIX case matters.
        let posix = vec![workspace("/Work/repo", "/Work/repo")];
        assert_eq!(owning_workspace("/work/repo", &posix, false), None);
        assert_eq!(owning_workspace("/Work/repo/a", &posix, false), Some(0));
    }

    #[test]
    fn a_parent_that_started_after_its_child_is_a_reused_pid_and_not_the_apps() {
        let mut stranger = row(20, 10, 50, "reused", None);
        stranger.started_ms = Some(1);
        let rows = vec![row(10, 1, 100, "momo-shell", None), stranger];
        assert_eq!(app_rows(&rows, Some(10)), vec![0]);
        assert!(app_rows(&rows, Some(999)).is_empty());
        assert!(app_rows(&rows, None).is_empty());
    }

    #[test]
    fn each_read_adds_one_point_to_the_series_it_answers() {
        let rows = vec![row(100, 1, 64, "bun", Some(TAG_A))];
        let sessions = vec![meta(TAG_A, "/series-test/ws", 100)];
        let workspaces = vec![workspace("/series-test/ws", "/series-test/ws")];
        let cpu = vec![None; 1];
        let first = with_history(attribute(
            &rows,
            &cpu,
            &sessions,
            Vec::new(),
            &workspaces,
            None,
            1,
            false,
            8,
            9_000_000,
        ));
        let second = with_history(attribute(
            &rows,
            &cpu,
            &sessions,
            Vec::new(),
            &workspaces,
            None,
            1,
            false,
            8,
            9_002_000,
        ));
        assert_eq!(
            second.workspaces[0].history.len(),
            first.workspaces[0].history.len() + 1
        );
        assert_eq!(
            *second.workspaces[0].sessions[0].history.last().unwrap(),
            64 << 20
        );
    }

    #[test]
    fn rates_come_from_two_samples_of_the_same_process() {
        let start = std::time::Instant::now();
        let later = start + std::time::Duration::from_millis(500);
        let before: Counters = HashMap::from([((1, 10), 1_000_000), ((2, 20), 5), ((3, 30), 0)]);
        // pid 2 is a new process under the same id (another start), pid 4 was not seen before.
        let after: Counters = HashMap::from([((1, 10), 251_000_000), ((2, 21), 9), ((4, 40), 7)]);
        let rates = rates_between(&before, start, &after, later);
        assert_eq!(rates.len(), 1, "{rates:?}");
        assert!((rates[&(1, 10)] - 50.0).abs() < 1e-9, "{rates:?}");
        // A counter that went back (a reused id the kernel reset) says nothing.
        let back: Counters = HashMap::from([((1, 10), 1)]);
        assert!(rates_between(&before, start, &back, later).is_empty());
    }

    /// The Resources popover's first read (and every read of a window that does not poll) measured no CPU at all: it
    /// only compared with an earlier read. A process that works shows its share of a core on the very first read.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn the_first_read_already_shows_what_a_busy_app_process_uses() {
        let mut busy = std::process::Command::new("sh")
            .args(["-c", "while :; do :; done"])
            .env_remove(TEST_TAG_ENV)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let params: Params = serde_json::from_value(serde_json::json!({
            "appPid": std::process::id(), "env": TEST_TAG_ENV
        }))
        .unwrap();
        let report = footprints(params, crate::server::Scope::detached(), Vec::new()).await;
        let pid = busy.id();
        let _ = busy.kill();
        let _ = busy.wait();
        let report = report.unwrap();
        let row = report
            .app
            .top_processes
            .iter()
            .find(|process| process.pid == pid)
            .unwrap_or_else(|| panic!("the busy child is the app's: {:?}", report.app));
        assert!(
            row.cpu_percent.is_some_and(|rate| rate > 0.0),
            "{:?}",
            report.app
        );
        assert!(report.app.cpu_percent.is_some_and(|rate| rate > 0.0));
    }

    /// The collector of this machine (Windows: Toolhelp32, the working set and the environment block; macOS: `ps` and
    /// each process's footprint; Linux: `/proc`): a tagged process this test starts is found and placed in its
    /// workspace, and this test's own process counts as the app.
    #[tokio::test]
    async fn the_collector_of_this_machine_finds_a_tagged_process_and_the_app() {
        const TAG: &str = "0123456789abcdef0123456789abcdef";
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("ping");
            command.args(["-n", "60", "127.0.0.1"]);
            command
        } else {
            let mut command = std::process::Command::new("sleep");
            command.arg("60");
            command
        };
        command
            .env(TEST_TAG_ENV, TAG)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = command.spawn().unwrap();
        let folder = std::env::temp_dir().join("momo-workspace-footprints");
        let folder = folder.to_string_lossy().into_owned();
        let mut report = None;
        // The environment can be read only once the process has started.
        for _ in 0..50 {
            let read = footprints(
                Params {
                    control_port: None,
                    host: None,
                    tabs: Vec::new(),
                    owned: None,
                    env: Some(TEST_TAG_ENV.into()),
                    sessions: vec![SessionMeta {
                        backend: None,
                        root_only: false,
                        bot_id: None,
                        bot_name: None,
                        tag: TAG.into(),
                        tab_id: None,
                        session_path: None,
                        cwd: Some(format!("{folder}/sub")),
                        label: Some("test".into()),
                        omp_pid: Some(child.id()),
                    }],
                    workspaces: vec![WorkspaceMeta {
                        path: folder.clone(),
                        name: None,
                        repo: None,
                        repo_name: None,
                    }],
                    app_pid: Some(std::process::id()),
                    top_per_session: None,
                    timeout_ms: None,
                },
                crate::server::Scope::detached(),
                Vec::new(),
            )
            .await
            .unwrap();
            if read.workspaces.iter().any(|w| w.process_count > 0) {
                report = Some(read);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let _ = child.kill();
        let _ = child.wait();
        let report = report.expect("the tagged process was never found");
        let workspace = &report.workspaces[0];
        assert!(workspace.known, "{report:?}");
        assert_eq!(workspace.sessions[0].footprint.omp_pid, Some(child.id()));
        assert!(workspace.bytes > 0, "{report:?}");
        assert!(report.app.process_count >= 1, "{report:?}");
        assert!(
            report.app.bytes > 1 << 20,
            "this test process holds more than a MiB: {report:?}"
        );
        assert!(
            report
                .app
                .top_processes
                .iter()
                .any(|p| p.pid == std::process::id())
        );
        assert_eq!(*report.history.last().unwrap(), report.total_bytes);
    }

    /// macOS only: a counted process reads its `phys_footprint`, not `ps`'s resident size.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_counts_the_footprint_of_the_apps_processes() {
        let mut rows = vec![row(std::process::id(), 1, 0, "test", None)];
        rows[0].bytes = 1;
        counted_bytes(&mut rows, std::iter::once(0));
        assert!(rows[0].bytes >= 1 << 20, "{:?}", rows[0]);
    }

    /// A web view's services that launchd started for the app (macOS `responsible_pid`) are the app's, with what they
    /// started; one that carries a session's tag stays the session's.
    #[test]
    fn the_apps_processes_include_the_services_started_for_it() {
        let mut rows = vec![
            row(10, 1, 40, "momo-shell", None),
            row(11, 10, 80, "node", None),
            row(20, 1, 150, "com.apple.WebKit.WebContent", None),
            row(21, 20, 5, "helper", None),
            row(30, 1, 17, "com.apple.WebKit.GPU", Some(TAG_A)),
            row(40, 1, 900, "someone-else", None),
        ];
        rows[2].adopted = true;
        rows[4].adopted = true;
        let mut found = app_rows(&rows, Some(10));
        found.sort_unstable();
        assert_eq!(found, vec![0, 1, 2, 3]);
    }

    #[test]
    fn names_tagged_sessions_by_pid_before_file_and_never_by_a_missing_identity() {
        let mut params: Params = serde_json::from_value(serde_json::json!({
            "sessions": [
                {"tag": "one", "ompPid": 41, "sessionPath": "/same"},
                {"tag": "two", "sessionPath": "/same"},
                {"tag": "three"}
            ],
            "tabs": [
                {"tabId": "by-file", "label": "File", "sessionPath": "/same", "botChatId":"bot"},
                {"tabId": "by-pid", "label": "Hosted chat", "pid": 41}
            ]
        }))
        .unwrap();
        name_sessions(&mut params.sessions, &params.tabs);
        let sessions = params.sessions;
        assert_eq!(sessions[0].tab_id.as_deref(), Some("by-pid"));
        assert_eq!(sessions[0].label.as_deref(), Some("Hosted chat"));
        assert_eq!(sessions[1].tab_id.as_deref(), Some("by-file"));
        assert_eq!(sessions[1].bot_id.as_deref(), Some("bot"));
        assert_eq!(sessions[2].tab_id, None);
    }

    /// A window with no omp tab at all: each live provider CLI and Direct API tab is a session of its own rooted at
    /// its lane's process, an omp or dead tab adds none, and a tab a session already names is not added twice.
    #[test]
    fn provider_cli_tabs_are_sessions_without_any_omp_tab() {
        let mut params: Params = serde_json::from_value(serde_json::json!({
            "tabs": [
                {"tabId": "claude", "cwd": "/work/app", "label": "Claude", "pid": 501,
                 "backend": {"kind": "provider_cli", "provider": "claude_code"}, "alive": true},
                {"tabId": "agy", "cwd": "/work/app", "label": "Antigravity", "pid": 502,
                 "backend": {"kind": "provider_cli", "provider": "antigravity"}, "alive": true},
                {"tabId": "codex-gone", "label": "Codex", "pid": 503,
                 "backend": {"kind": "provider_cli", "provider": "codex"}, "alive": false},
                {"tabId": "omp", "label": "omp", "pid": 504, "backend": {"kind": "omp"}, "alive": true}
            ]
        }))
        .unwrap();
        add_backend_tabs(&mut params);
        let roots: Vec<_> = params
            .sessions
            .iter()
            .map(|s| (s.tag.as_str(), s.omp_pid, s.root_only))
            .collect();
        assert_eq!(
            roots,
            vec![
                ("tab:claude", Some(501), true),
                ("tab:agy", Some(502), true)
            ]
        );
        add_backend_tabs(&mut params);
        assert_eq!(params.sessions.len(), 2);

        let rows = vec![
            row(10, 1, 40, "momo-shell", None),
            row(501, 10, 300, "claude", Some("tab:claude")),
            row(601, 501, 20, "node", Some("tab:claude")),
            row(502, 10, 120, "agy", Some("tab:agy")),
        ];
        let report = attribute(
            &rows,
            &[None; 4],
            &params.sessions,
            Vec::new(),
            &[workspace("/work/app", "/work/app")],
            Some(10),
            0,
            false,
            usize::MAX,
            1,
        );
        let workspace = &report.workspaces[0];
        assert_eq!(workspace.sessions.len(), 2);
        assert_eq!(workspace.bytes, (300 + 20 + 120) << 20);
        assert_eq!(report.app.bytes, 40 << 20);
        assert_eq!(report.agent_bytes, (300 + 20 + 120) << 20);
    }

    /// A terminal names its tab by main's owner key `<windowId>:<tabId>`: such a terminal is that tab's (its name and
    /// folder); a window's quick terminal and a tab no window has open are nobody's.
    #[test]
    fn terminals_find_their_tab_by_the_window_owner_key() {
        let params: Params = serde_json::from_value(serde_json::json!({
            "tabs": [{"tabId": "tab-1", "cwd": "/work/app", "label": "Fix the build", "alive": true}]
        }))
        .unwrap();
        let pty = |id: &str, owner: &str| -> PtyUse {
            serde_json::from_value(serde_json::json!({
                "id": id, "incarnation": "live", "pid": 903, "owner": owner, "title": "shell",
                "shell": "zsh", "cwd": "/"
            }))
            .unwrap()
        };
        let mut ptys = vec![
            pty("own", "7:tab-1"),
            pty("scratch", "7:~scratch"),
            pty("elsewhere", "99:other-tab"),
            pty("peer", "peer:device-1:tab-1"),
        ];
        attach_ptys(&mut ptys, &params.tabs, &params.sessions);
        let seen: Vec<_> = ptys
            .iter()
            .map(|p| {
                (
                    p.id.as_str(),
                    p.attached,
                    p.owner_label.as_deref(),
                    p.workspace.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            seen,
            vec![
                ("own", true, Some("Fix the build"), Some("/work/app")),
                ("scratch", false, None, None),
                ("elsewhere", false, None, None),
                ("peer", false, None, None),
            ]
        );
        assert_eq!(owner_tab("7:tab-1"), Some("tab-1"));
        assert_eq!(owner_tab("tab-1"), None);
    }

    /// The real lazy path of a Claude Code tab, across main's two ids: the backend registers its children under the
    /// sidecar's lane id, the read lists the tab by its own id with that lane beside it (`laneTab`). The lane reports
    /// its start with no pid and the backend starts `claude` only for a turn; while that turn runs the CLI and what it
    /// started count once, under the tab's chat row and not under the app that spawned them; once the turn's process
    /// exited, the next read no longer has it.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_claude_tabs_cli_counts_once_under_its_chat_only_while_it_runs() {
        use crate::agent::adapter::AgentAdapter;
        use crate::agent::backends::claude_cli::ClaudeCliAdapter;
        use crate::agent::types::{SessionSpec, TurnInput};
        use live_cli_reads::{chat, places, read, until_counted};
        use std::os::unix::fs::PermissionsExt;

        const TAB: &str = "ui-tab-1";
        const LANE: &str = "lane-uuid-999";
        const CLAUDE: &str = "claude_code";
        let dir = tempfile::tempdir().unwrap();
        let release = dir.path().join("release");
        let script = dir.path().join("fake-claude.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat >/dev/null\nsleep 30 </dev/null >/dev/null 2>&1 &\nwhile [ ! -f '{}' ]; do sleep 0.05; done\nkill $!\nexit 0\n",
                release.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let folder = dir.path().to_string_lossy().into_owned();

        let adapter = ClaudeCliAdapter::with_binary(&script);
        let mut session = adapter
            .start(SessionSpec::new(LANE, dir.path()))
            .await
            .unwrap();
        let mut events = session.take_events().unwrap();
        assert_eq!(
            session.pid(),
            None,
            "a Claude Code tab starts no process before a turn"
        );
        let before = read(TAB, LANE, CLAUDE, &folder).await;
        assert_eq!(
            chat(&before, TAB).map(|s| s.footprint.process_count),
            Some(0),
            "{before:?}"
        );

        adapter
            .send_turn(&session, TurnInput::text("hello"))
            .await
            .unwrap();
        let live = super::super::live_cli::of_lane(LANE);
        assert_eq!(
            live.len(),
            1,
            "the turn's claude is registered under its lane"
        );
        assert!(super::super::live_cli::of_lane(TAB).is_empty());
        let cli = live[0];
        let running = until_counted(TAB, LANE, CLAUDE, &folder, 2).await;
        assert_eq!(
            places(&running, cli),
            vec![format!("chat:{TAB}")],
            "{running:?}"
        );
        let chat_row = chat(&running, TAB).unwrap();
        let descendant = chat_row
            .footprint
            .top_processes
            .iter()
            .find(|p| p.ppid == cli)
            .expect("what the CLI started is the chat's");
        assert_eq!(
            places(&running, descendant.pid),
            vec![format!("chat:{TAB}")]
        );

        std::fs::write(&release, b"").unwrap();
        // The turn's process exits (this stand-in writes no result, so no turn end is told): once it is reaped it is
        // no longer the lane's.
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            while !super::super::live_cli::of_lane(LANE).is_empty() {
                while events.try_recv().is_ok() {}
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the exited CLI stayed registered under its lane");
        let after = read(TAB, LANE, CLAUDE, &folder).await;
        assert!(places(&after, cli).is_empty(), "{after:?}");
        assert_eq!(
            chat(&after, TAB).map(|s| s.footprint.process_count),
            Some(0),
            "{after:?}"
        );
    }
}
