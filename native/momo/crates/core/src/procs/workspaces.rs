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

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::accounting::{OrphanGroup, SessionFootprint, SessionMeta, TrackedProcess, aggregate};
use super::{Row, SESSION_TAG_ENV, STOCK_WORKER_ARG, begot, check_env, check_tag, cpu_ns, scan};
use crate::memory::series::series;
use crate::server::{Call, Fault, Registry, Reply};

const DEFAULT_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_TOP_PER_SESSION: usize = 8;
const MAX_TOP_PER_SESSION: usize = 32;
const APP_TOP: usize = 8;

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
struct Params {
    #[serde(default)]
    env: Option<String>,
    #[serde(default)]
    sessions: Vec<SessionMeta>,
    #[serde(default)]
    workspaces: Vec<WorkspaceMeta>,
    /// The process the app runs as (the shell, else main): it and what it started without a tag are the app's.
    #[serde(default)]
    app_pid: Option<u32>,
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
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceUse {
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
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUse {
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
    pub bytes: u64,
    pub process_count: usize,
    pub groups: Vec<OrphanGroup>,
    pub history: Vec<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceReport {
    pub sampled_at_ms: u64,
    /// Sessions, closed sessions and the app together.
    pub total_bytes: u64,
    pub workspaces: Vec<WorkspaceUse>,
    pub app: AppUse,
    pub closed: ClosedUse,
    pub history: Vec<u64>,
    /// The scan and attribution's wall time.
    pub ms: u64,
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("procs.workspaceFootprints", |call| {
        Box::pin(workspace_footprints(call))
    });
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

/// The app's processes: `app_pid` and, below it, every process that carries no tag (a tagged one is a session's,
/// and so is what it started).
fn app_rows(rows: &[Row], app_pid: Option<u32>) -> Vec<usize> {
    let Some(app_pid) = app_pid else {
        return Vec::new();
    };
    let Some(root) = rows.iter().position(|row| row.pid == app_pid) else {
        return Vec::new();
    };
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        children.entry(row.ppid).or_default().push(index);
    }
    let mut found = vec![root];
    let mut seen: HashSet<u32> = HashSet::from([app_pid]);
    let mut queue = VecDeque::from([root]);
    while let Some(index) = queue.pop_front() {
        let parent = &rows[index];
        for &child in children
            .get(&parent.pid)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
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
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for footprint in report.sessions {
        let cwd = footprint.cwd.clone().unwrap_or_default();
        let (key, path, name, repo, repo_name, known) =
            match owning_workspace(&cwd, workspaces, windows) {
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
                    format!("c{}", normalized(&cwd, windows)),
                    cwd.clone(),
                    if cwd.is_empty() {
                        String::new()
                    } else {
                        base_name(&cwd)
                    },
                    None,
                    None,
                    false,
                ),
            };
        let index = *by_key.entry(key).or_insert_with(|| {
            buckets.push(WorkspaceUse {
                path,
                name,
                repo,
                repo_name,
                known,
                bytes: 0,
                cpu_ms: 0,
                process_count: 0,
                sessions: Vec::new(),
                history: Vec::new(),
            });
            buckets.len() - 1
        });
        let bucket = &mut buckets[index];
        bucket.bytes = bucket.bytes.saturating_add(footprint.total_bytes);
        bucket.cpu_ms = bucket.cpu_ms.saturating_add(footprint.total_cpu_ms);
        bucket.process_count += footprint.process_count;
        bucket.sessions.push(SessionUse {
            footprint,
            history: Vec::new(),
        });
    }
    buckets.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));

    let app_indices = app_rows(rows, app_pid);
    let mut app_processes: Vec<TrackedProcess> = app_indices
        .iter()
        .map(|&index| {
            let row = &rows[index];
            TrackedProcess {
                pid: row.pid,
                ppid: row.ppid,
                name: row.name.clone(),
                bytes: row.bytes,
                cpu_ms: None,
                started_ms: row.started_ms,
                omp: false,
                stock: false,
            }
        })
        .collect();
    let app_bytes = app_processes.iter().map(|p| p.bytes).sum();
    let app_count = app_processes.len();
    app_processes.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.pid.cmp(&b.pid)));
    app_processes.truncate(APP_TOP);

    let total_bytes = report
        .total_session_bytes
        .saturating_add(report.total_orphan_bytes)
        .saturating_add(app_bytes);
    WorkspaceReport {
        sampled_at_ms,
        total_bytes,
        workspaces: buckets,
        app: AppUse {
            pid: app_pid,
            bytes: app_bytes,
            process_count: app_count,
            top_processes: app_processes,
            history: Vec::new(),
        },
        closed: ClosedUse {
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
    for workspace in &mut report.workspaces {
        let key = format!("ws:{}", workspace.path);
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
        workspace.history = kept.read(&format!("ws:{}", workspace.path), now);
        for session in &mut workspace.sessions {
            session.history = kept.read(&format!("s:{}", session.footprint.tag), now);
        }
    }
    report
}

async fn workspace_footprints(call: Call) -> Result<Reply, Fault> {
    let params: Params = call.params()?;
    Reply::json(&footprints(params, call.scope).await?)
}

async fn footprints(params: Params, scope: crate::server::Scope) -> Result<WorkspaceReport, Fault> {
    let started = std::time::Instant::now();
    let env = params.env.as_deref().unwrap_or(SESSION_TAG_ENV);
    check_env(env)?;
    for session in &params.sessions {
        check_tag(&session.tag)?;
    }
    let args_of: HashSet<String> = params.sessions.iter().map(|s| s.tag.clone()).collect();
    let mut rows = scan(
        env,
        params.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS),
        scope,
        args_of,
        false,
    )
    .await?;
    let app = app_rows(&rows, params.app_pid);
    let tagged: Vec<usize> = (0..rows.len()).filter(|&i| rows[i].tag.is_some()).collect();
    counted_bytes(&mut rows, app.into_iter().chain(tagged));
    let cpu_ms: Vec<Option<u64>> = rows
        .iter()
        .map(|row| {
            row.tag
                .as_ref()
                .and_then(|_| cpu_ns(row).map(|ns| ns / 1_000_000))
        })
        .collect();
    let top = params
        .top_per_session
        .unwrap_or(DEFAULT_TOP_PER_SESSION)
        .clamp(1, MAX_TOP_PER_SESSION);
    let report = attribute(
        &rows,
        &cpu_ms,
        &params.sessions,
        &params.workspaces,
        params.app_pid,
        std::process::id(),
        cfg!(windows),
        top,
        crate::clock::now_ms(),
    );
    let mut report = with_history(report);
    report.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(report)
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
            &workspaces,
            Some(10),
            12,
            false,
            8,
            5_000,
        );

        let by_path = |path: &str| report.workspaces.iter().find(|w| w.path == path).unwrap();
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

    /// The collector of this machine (Windows: Toolhelp32, the working set and the environment block; macOS: `ps` and
    /// each process's footprint; Linux: `/proc`): a tagged process this test starts is found and placed in its
    /// workspace, and this test's own process counts as the app.
    #[tokio::test]
    async fn the_collector_of_this_machine_finds_a_tagged_process_and_the_app() {
        const ENV: &str = "MOMO_TEST_WORKSPACE_FOOTPRINTS";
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
            .env(ENV, TAG)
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
                    env: Some(ENV.into()),
                    sessions: vec![SessionMeta {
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
}
