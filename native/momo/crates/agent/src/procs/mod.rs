//! The processes of Momo's sessions. Every omp inherits its session's tag, as do the processes it starts, even
//! after their parent dies. `procs.pressureRecord` names the largest memory users. `procs.end` ends what a closed
//! session left running, asking politely first and forcing what is left.
//!
//! For the tags it is asked about, `procs.list` also says whose output path is closed: a process whose standard output
//! or error is a pipe or socket a write to which fails, with what is known of the other end (`Peer`). The relaunch of
//! 20 Nov 2026 left a server whose reader had ended; each write failed, the server logged the failure, which failed
//! again, and next-server spun at 100 % CPU. A closed path alone does not say the reader is gone: on macOS a process's
//! own `shutdown(SHUT_WR)` closes it too (`crate::sys::output_closed`). Of those it names the TCP ports they listen on
//! and, with `sampleMs`, the CPU they use. It never answers a command line's arguments, which can hold tokens.
//! `procs.end` with `only` ends just the processes named by their id and start.
//!
//! `procs.ports` answers the TCP ports the processes of some tags listen on (Orca's workspace ports,
//! `src/main/ports/local-workspace-platform-port-scanner.ts:74-145`, read by the session tag instead of the folder):
//! each listener with its id and start, the same pair `procs.end` `only` takes to end it. Stock's shared workers
//! (`keepArg`) and the pids in `exclude` (a tab's own omp, whose browser relay listens) are left out. Every ask made
//! while a scan for it runs, whatever its tags, is answered from that one scan and one read of the listening sockets
//! (`port_scans.rs`).
//!
//! Reading another process's environment and command line: Windows reads the process's own memory (its PEB's
//! `RTL_USER_PROCESS_PARAMETERS`, `sys.rs`), macOS asks `sysctl(KERN_PROCARGS2)`, Linux (tests and CI) reads
//! `/proc/<pid>/environ` and `cmdline`. The list is a Toolhelp32 snapshot on Windows, the kernel's read in this
//! process on macOS (`memory::listed`: what `ps -axo pid=,ppid=,rss=,etime=,comm=` printed, with no `ps` started on
//! each of the port and memory panels' polls) and that `ps` elsewhere. A process this user may not read (another
//! user's, an elevated or a protected one), a zombie and one that exited have no readable environment and so no tag:
//! never a target, and a target that becomes one counts as gone. macOS and Linux show the environment a process was
//! started with, Windows the one it holds now.
//!
//! `procs.consoles` (Windows) lists the console windows a person sees and whose each new one is: Momo starts every
//! program without a window, so one that shows is a start that missed that, a tool's own doing, or not Momo's.

mod accounting;
mod dismissed;
#[cfg(target_os = "macos")]
mod hidden;
pub mod ipc;
mod leftovers;
#[cfg(target_os = "linux")]
mod linux_groups;
pub mod live_cli;
mod port_scans;
mod pressure_record;
pub use pressure_record::desktop_pressure;
pub mod workspaces;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::memory::blocking;
#[cfg(windows)]
use crate::relock::Relock;
use crate::server::{Fault, Registry, Reply, Scope};

/// How many times `procs.end` scans and ends: a supervisor may start a tagged process again once its child ended.
const ROUNDS: usize = 5;
/// How often the polite wait looks whether what was asked is gone.
const GRACE_POLL: Duration = Duration::from_millis(100);
/// How often the wait after the force looks: a killed process is gone within milliseconds.
const FORCED_POLL: Duration = Duration::from_millis(10);
/// Never signalled: the idle process and `System` (Windows), the kernel and init or launchd (Unix).
const PROTECTED: [u32; 3] = [0, 1, 4];

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListParams {
    env: String,
    timeout_ms: u64,
    /// The tags whose processes come with their working folder, whether their output has a reader, and `stock`.
    #[serde(default)]
    tags: Vec<String>,
    /// Marks those that are a shared worker (an argument starting with it) or under one (`stock`).
    #[serde(default)]
    keep_arg: Option<String>,
    /// How long to measure the CPU of those whose output path is closed (`cpuPercent`); none: not measured.
    #[serde(default)]
    sample_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndParams {
    env: String,
    tags: Vec<String>,
    #[serde(default)]
    keep_arg: Option<String>,
    /// Only these processes, each by its id and its start as `procs.list` named it: one whose id now names a process
    /// that started at another time is not it.
    #[serde(default)]
    only: Option<Vec<Pinned>>,
    grace_ms: u64,
    timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pinned {
    pid: u32,
    started_ms: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PortsParams {
    env: String,
    tags: Vec<String>,
    timeout_ms: u64,
    #[serde(default)]
    keep_arg: Option<String>,
    /// Processes never listed: the tabs' own omps.
    #[serde(default)]
    exclude: Vec<u32>,
}

/// One tagged process that listens on TCP, a row of `procs.ports`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listener {
    pub tag: String,
    pub pid: u32,
    /// As `procs.end` `only` names the process.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_ms: Option<u64>,
    pub name: String,
    /// Ascending, each once.
    pub ports: Vec<u16>,
}

/// The variable a session's tag is in (`SESSION_TAG_ENV`, `src/main/omp-launch.ts`).
pub const SESSION_TAG_ENV: &str = "MOMO_SESSION_TAG";
/// One-release read bridge for processes that survived v0.7.8. New sessions only write SESSION_TAG_ENV.
const LEGACY_SESSION_TAG_ENV: &str = "OMP_GUI_SESSION_TAG";

/// The core started a tab's omp `pid` with `tag`, leading a process group of its own: what it starts in that group
/// stays the session's on macOS, which hides the environment of Apple's own programs (`hidden.rs`).
#[cfg(target_os = "macos")]
pub fn started_session_omp(pid: u32, tag: &str) {
    hidden::started_leader(SESSION_TAG_ENV, pid, tag);
}
#[cfg(target_os = "linux")]
pub fn started_session_omp(pid: u32, tag: &str) {
    linux_groups::started(pid, tag);
}
/// Stock's shared workers (`STOCK_WORKER_ARG`, `src/main/session-processes.ts`): theirs, never a session's server.
pub const STOCK_WORKER_ARG: &str = "__omp_worker_";

pub use momo_base::procs::Peer;

/// One process as a scan saw it, and a row of `procs.list`.
#[derive(Debug, Default, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
struct Row {
    #[serde(skip)]
    rate: Option<f64>,
    /// macOS: started by launchd for the app, which the system holds responsible for it (a WKWebView's WebContent,
    /// GPU and Networking services, `sys::responsible_pid`): the app's though not its child.
    #[serde(skip)]
    adopted: bool,
    pid: u32,
    ppid: u32,
    /// Resident bytes (Windows: the working set); 0 when unreadable (on macOS another user's process).
    bytes: u64,
    /// When it started, in ms since the Unix epoch: to the millisecond on Windows and macOS (where another user's
    /// process has none); else to the second.
    #[serde(skip_serializing_if = "Option::is_none")]
    started_ms: Option<u64>,
    /// Its executable's file name (macOS: that of its `argv[0]` where it can be read, as `ps -o comm=` named it).
    name: String,
    /// The asked variable's value in its environment, when that could be read and holds one; on macOS, for a process
    /// whose environment the system hides, the tag of the session it was found to belong to (`hidden.rs`).
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    /// The tag was not read but found (`hidden.rs`): the process is that tag's only while its id names a process that
    /// started at this time (ms, to the microsecond the kernel keeps). Read only where Unix signals by tag.
    #[serde(skip)]
    #[cfg(unix)]
    pinned_start: Option<u64>,
    /// Its command line's arguments, read only where `keepArg` is checked. Never answered: they can hold secrets.
    #[serde(skip)]
    args: Vec<String>,
    /// Its working folder, for the tags asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    /// A shared worker (`keepArg`) or under one, for the tags asked.
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    stock: bool,
    /// Its standard output or error path is closed, so a write to it fails: what is known of the other end. Read only
    /// for the tags asked, and never on Linux.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    output_closed: Option<Peer>,
    /// Of one whose output path is closed: the share of one core it used over `sampleMs`, in percent.
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_percent: Option<u32>,
    /// Of one whose output path is closed: the TCP ports it listens on.
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    ports: Vec<u16>,
    /// The handle its environment was read through, which `procs.end` ends it through.
    #[cfg(windows)]
    #[serde(skip)]
    process: Option<crate::sys::Process>,
}

#[derive(Debug, Serialize)]
struct Ended {
    pid: u32,
    name: String,
    bytes: u64,
    /// It still ran when the force reached it.
    forced: bool,
}

#[derive(Debug, PartialEq, Serialize)]
struct Named {
    pid: u32,
    name: String,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    ended: Vec<Ended>,
    /// Targets still running at the end.
    left: Vec<Named>,
    /// Shared workers (`keepArg`) and what they started, never signalled.
    kept: Vec<Named>,
    /// Asked tags this process or one of its ancestors carries: the app itself runs under them, so nothing with one
    /// of them was touched.
    own: Vec<String>,
}

pub fn register(registry: &mut Registry) {
    accounting::register(registry);
    ipc::register(registry);
    pressure_record::register(registry);
    momo_base::handle!(registry, "procs.list", |call| async move {
        let params: ListParams = call.params()?;
        Reply::json(&list(params, call.scope).await?)
    });
    momo_base::handle!(registry, "procs.end", |call| async move {
        let params: EndParams = call.params()?;
        Reply::json(&end(params, call.scope).await?)
    });
    #[cfg(windows)]
    momo_base::handle!(registry, "procs.consoles", |call| async move {
        let params: ConsolesParams = call.params()?;
        Reply::json(&consoles(params).await?)
    });
    momo_base::handle!(registry, "procs.ports", |call| async move {
        let params: PortsParams = call.params()?;
        check_env(&params.env)?;
        check_keep_arg(params.keep_arg.as_deref())?;
        Reply::json(
            &listeners(
                &params.env,
                &params.tags,
                params.keep_arg.as_deref(),
                &params.exclude,
                params.timeout_ms,
                call.scope,
            )
            .await?,
        )
    });
}

/// A name a variable can have: not empty, no `=` (which ends a name) and no NUL (which ends an entry).
fn check_env(env: &str) -> Result<(), Fault> {
    if env.is_empty() || env.contains(['=', '\0']) {
        return Err(Fault::new(
            "invalid_params",
            format!("{env:?} is no environment variable name"),
        ));
    }
    Ok(())
}

/// A session's tag as main makes them: 32 lowercase hex digits. Anything else is a caller's mistake, refused before it
/// can end anything.
fn check_tag(tag: &str) -> Result<(), Fault> {
    if tag.len() == 32
        && tag
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Ok(());
    }
    Err(Fault::new(
        "invalid_params",
        format!("{tag:?} is no session tag"),
    ))
}

fn check_tags(tags: &[String]) -> Result<(), Fault> {
    tags.iter().try_for_each(|tag| check_tag(tag))
}

fn check_keep_arg(keep_arg: Option<&str>) -> Result<(), Fault> {
    if keep_arg == Some("") {
        return Err(Fault::new(
            "invalid_params",
            "keepArg is empty, which every argument starts with",
        ));
    }
    Ok(())
}

/// The TCP ports the processes of `tags` listen on, by process: each by its id and start, ordered by its lowest port.
/// Stock's workers (`keep_arg`) and what they started, and the pids of `exclude`, are not listed. The scan under way
/// for `env` answers, if one runs (`port_scans.rs`); `timeout_ms` bounds the one this ask starts.
pub async fn listeners(
    env: &str,
    tags: &[String],
    keep_arg: Option<&str>,
    exclude: &[u32],
    timeout_ms: u64,
    scope: Scope,
) -> Result<Vec<Listener>, Fault> {
    check_tags(tags)?;
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let scanned = env.to_owned();
    let seen = PORT_SCANS
        .get(env, scope, move || seen_listening(scanned, timeout_ms))
        .await?;
    let tags: HashSet<String> = tags.iter().cloned().collect();
    Ok(pick(&seen, std::process::id(), &tags, keep_arg, exclude))
}

/// The port scans under way, and the ends that keep a later ask out of one (`port_scans.rs`).
static PORT_SCANS: port_scans::Shared<Listening> = port_scans::Shared::new();

/// What one port scan saw: every process, and the TCP ports each tagged one listens on.
struct Listening {
    rows: Vec<Row>,
    ports: HashMap<u32, Vec<u16>>,
}

/// Every process, each tagged one with its arguments and its start as `procs.end` `only` reads it, and the ports the
/// tagged ones listen on: what any tags' listeners are picked from. The scan runs for every ask that joins it, so no
/// ask's cancel stops it.
async fn seen_listening(env: String, timeout_ms: u64) -> Result<Listening, Fault> {
    #[cfg(test)]
    tests::port_scan_began(&env);
    let rows = scan_asked(&env, timeout_ms, Scope::detached(), Asked::Starts).await?;
    // Asks read the rows after the scan ends: no handle to every process stays open meanwhile.
    #[cfg(windows)]
    let rows: Vec<Row> = rows
        .into_iter()
        .map(|row| Row {
            process: None,
            ..row
        })
        .collect();
    let pids: Vec<u32> = rows
        .iter()
        .filter(|row| row.tag.is_some())
        .map(|row| row.pid)
        .collect();
    let ports = if pids.is_empty() {
        HashMap::new()
    } else {
        blocking(move || Ok(crate::sys::listening_ports(&pids))).await?
    };
    Ok(Listening { rows, ports })
}

/// The listeners of `tags` among what a port scan saw, from this process `me`: neither stock's workers (`keep_arg`)
/// and what they started nor `exclude`.
fn pick(
    seen: &Listening,
    me: u32,
    tags: &HashSet<String>,
    keep_arg: Option<&str>,
    exclude: &[u32],
) -> Vec<Listener> {
    let kept: HashSet<usize> = kept_workers(&seen.rows, me, tags, keep_arg)
        .into_iter()
        .collect();
    let tagged = seen.rows.iter().enumerate().filter_map(|(index, row)| {
        (!kept.contains(&index)
            && !exclude.contains(&row.pid)
            && row.tag.as_ref().is_some_and(|tag| tags.contains(tag)))
        .then_some(row)
    });
    listening(tagged, &seen.ports)
}

/// Each tagged row that listens, with its ports ascending, ordered by its lowest port.
fn listening<'a>(
    rows: impl IntoIterator<Item = &'a Row>,
    ports: &HashMap<u32, Vec<u16>>,
) -> Vec<Listener> {
    let mut found: Vec<Listener> = rows
        .into_iter()
        .filter_map(|row| {
            let mut listened = ports.get(&row.pid)?.clone();
            if listened.is_empty() {
                return None;
            }
            listened.sort_unstable();
            listened.dedup();
            Some(Listener {
                tag: row.tag.clone()?,
                pid: row.pid,
                started_ms: row.started_ms,
                name: row.name.clone(),
                ports: listened,
            })
        })
        .collect();
    found.sort_by_key(|listener| (listener.ports[0], listener.pid));
    found
}

async fn list(params: ListParams, scope: Scope) -> Result<Vec<Row>, Fault> {
    check_env(&params.env)?;
    check_tags(&params.tags)?;
    check_keep_arg(params.keep_arg.as_deref())?;
    let tags: HashSet<String> = params.tags.into_iter().collect();
    let detail = !tags.is_empty();
    let mut rows = scan(
        &params.env,
        params.timeout_ms,
        scope.clone(),
        tags.clone(),
        detail,
    )
    .await?;
    for index in kept_workers(&rows, std::process::id(), &tags, params.keep_arg.as_deref()) {
        rows[index].stock = true;
    }
    let deaf: Vec<usize> = (0..rows.len())
        .filter(|&index| rows[index].output_closed.is_some())
        .collect();
    if deaf.is_empty() {
        return Ok(rows);
    }
    let pids: Vec<u32> = deaf.iter().map(|&index| rows[index].pid).collect();
    let mut ports = blocking(move || Ok(crate::sys::listening_ports(&pids))).await?;
    for &index in &deaf {
        rows[index].ports = ports.remove(&rows[index].pid).unwrap_or_default();
    }
    if let Some(sample_ms) = params.sample_ms {
        let before: Vec<Option<u64>> = deaf.iter().map(|&index| cpu_ns(&rows[index])).collect();
        let started = Instant::now();
        tokio::time::sleep(Duration::from_millis(sample_ms)).await;
        if scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let elapsed = started.elapsed().as_nanos().max(1);
        for (&index, before) in deaf.iter().zip(before) {
            if let (Some(before), Some(after)) = (before, cpu_ns(&rows[index])) {
                let used = u128::from(after.saturating_sub(before));
                rows[index].cpu_percent = u32::try_from(used * 100 / elapsed).ok();
            }
        }
    }
    Ok(rows)
}

/// The CPU time a process has used, in ns, through the handle it was read through: the same process.
#[cfg(windows)]
fn cpu_ns(row: &Row) -> Option<u64> {
    row.process.as_ref()?.cpu_ns()
}

/// The CPU time a process has used, in ns.
#[cfg(unix)]
fn cpu_ns(row: &Row) -> Option<u64> {
    crate::sys::cpu_ns(row.pid)
}

/// Tags of the kernel-identified control socket peer and its ancestors. They can deny a call, never grant it.
pub async fn peer_tags(pid: u32) -> Option<HashSet<String>> {
    let rows = scan(
        SESSION_TAG_ENV,
        2000,
        Scope::detached(),
        HashSet::new(),
        false,
    )
    .await
    .ok()?;
    let by_pid: HashMap<_, _> = rows.iter().map(|row| (row.pid, row)).collect();
    let mut row = *by_pid.get(&pid)?;
    let mut seen = HashSet::new();
    let mut tags = HashSet::new();
    while seen.insert(row.pid) {
        if let Some(tag) = &row.tag {
            tags.insert(tag.clone());
        }
        let Some(parent) = by_pid.get(&row.ppid) else {
            break;
        };
        row = parent;
    }
    Some(tags)
}

#[cfg(windows)]
type SessionJobs = Vec<(String, std::sync::Arc<crate::sys::ProcessTree>)>;
#[cfg(windows)]
static SESSION_JOBS: std::sync::Mutex<SessionJobs> = std::sync::Mutex::new(Vec::new());

#[cfg(windows)]
pub fn track_session_job(tag: &str, job: std::sync::Arc<crate::sys::ProcessTree>) {
    let mut jobs = SESSION_JOBS.relock();
    jobs.retain(|(_, job)| job.is_empty().ok() != Some(true));
    jobs.push((tag.to_owned(), job));
}

/// Stop the actual provider groups/jobs, including children that outlived their group leader.
pub async fn stop_worker_groups(tag: &str) -> bool {
    if check_tag(tag).is_err() {
        return false;
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        use hidden as tracking;
        #[cfg(target_os = "linux")]
        use linux_groups as tracking;
        let groups = tracking::worker_groups(tag);
        let empty = || {
            groups.iter().all(|&(pid, start)| {
                tracking::same_group(pid, start)
                    .is_ok_and(|same| !same || crate::sys::group_empty(pid).ok() == Some(true))
            })
        };
        for force in [false, true] {
            for &(pid, start) in &groups {
                if tracking::same_group(pid, start).ok() == Some(true) {
                    crate::sys::signal_group(pid, force);
                }
            }
            let until =
                tokio::time::Instant::now() + Duration::from_millis(if force { 2000 } else { 250 });
            while !empty() && tokio::time::Instant::now() < until {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if empty() {
                return true;
            }
        }
        false
    }
    #[cfg(windows)]
    {
        let jobs: Vec<_> = SESSION_JOBS
            .relock()
            .iter()
            .filter(|(owner, _)| owner == tag)
            .map(|(_, job)| job.clone())
            .collect();
        for job in &jobs {
            job.end();
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            while jobs.iter().any(|job| job.is_empty().ok() != Some(true)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok()
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = tag;
        false
    }
}

/// A successful final census after the registry ended the worker's own process handle.
pub async fn item_worker_gone(tag: &str) -> bool {
    if check_tag(tag).is_err() {
        return false;
    }
    scan(
        SESSION_TAG_ENV,
        2_000,
        Scope::detached(),
        HashSet::new(),
        false,
    )
    .await
    .is_ok_and(|rows| !rows.iter().any(|row| row.tag.as_deref() == Some(tag)))
}

/// A process that carries a session's tag: its id, executable's file name and arguments. The arguments can hold
/// secrets: read them, never answer or log them.
pub struct TaggedProcess {
    pub pid: u32,
    pub name: String,
    pub args: Vec<String>,
}

/// The processes that carry `tag` now (its omp and everything it started); none when the scan fails.
pub async fn tagged_processes(tag: &str) -> Vec<TaggedProcess> {
    if check_tag(tag).is_err() {
        return Vec::new();
    }
    let rows = scan(
        SESSION_TAG_ENV,
        2_000,
        Scope::detached(),
        HashSet::from([tag.to_owned()]),
        false,
    )
    .await
    .unwrap_or_default();
    rows.into_iter()
        .filter(|row| row.tag.as_deref() == Some(tag))
        .map(|row| TaggedProcess {
            pid: row.pid,
            name: row.name,
            args: row.args,
        })
        .collect()
}

/// A closed tab may leave a tool outside its provider's process group. Confirm its own tag, too.
pub async fn finish_closed_worker(tag: &str) -> bool {
    if !stop_worker_groups(tag).await {
        return false;
    }
    if item_worker_gone(tag).await {
        return true;
    }
    let params = EndParams {
        env: SESSION_TAG_ENV.into(),
        tags: vec![tag.into()],
        only: None,
        keep_arg: Some(STOCK_WORKER_ARG.into()),
        grace_ms: 250,
        timeout_ms: 3_000,
    };
    end(params, Scope::detached()).await.is_ok() && item_worker_gone(tag).await
}

async fn end(params: EndParams, scope: Scope) -> Result<Report, Fault> {
    check_env(&params.env)?;
    check_tags(&params.tags)?;
    check_keep_arg(params.keep_arg.as_deref())?;
    let _settled = EndSettled(&params.env);
    let deadline = Instant::now() + Duration::from_millis(params.timeout_ms);
    let grace = Duration::from_millis(params.grace_ms);
    let tags: HashSet<String> = params.tags.into_iter().collect();
    // `only` names processes by their start, which a detailed scan reads to the millisecond.
    let detail = params.only.is_some();
    let args_of = if params.keep_arg.is_some() || detail {
        tags.clone()
    } else {
        HashSet::new()
    };
    let me = std::process::id();
    let mut ender = Ender::new(&params.env);
    let mut report = Report::default();
    let mut own = BTreeSet::new();
    let mut running = Vec::new();
    for round in 0..=ROUNDS {
        if scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if round > 0 && remaining.is_zero() {
            break;
        }
        let timeout_ms = u64::try_from(remaining.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        let rows = match scan(
            &params.env,
            timeout_ms,
            scope.clone(),
            args_of.clone(),
            detail,
        )
        .await
        {
            Ok(rows) => rows,
            Err(fault) if round == 0 => return Err(fault),
            // What earlier rounds left running is what is known.
            Err(_) => break,
        };
        let mut plan = plan(&rows, me, &tags, params.keep_arg.as_deref());
        if let Some(only) = &params.only {
            plan.targets.retain(|&index| {
                let row = &rows[index];
                only.iter().any(|pinned| {
                    pinned.pid == row.pid && Some(pinned.started_ms) == row.started_ms
                })
            });
        }
        own.extend(plan.own);
        for &kept in &plan.kept {
            let row = &rows[kept];
            if !report.kept.iter().any(|named| named.pid == row.pid) {
                report.kept.push(Named {
                    pid: row.pid,
                    name: row.name.clone(),
                });
            }
        }
        let targets: Vec<Target> = rows
            .into_iter()
            .enumerate()
            .filter(|(index, _)| plan.targets.binary_search(index).is_ok())
            .filter_map(|(_, row)| Target::of(row))
            .collect();
        if targets.is_empty() || round == ROUNDS {
            running = targets.into_iter().map(Target::named).collect();
            break;
        }
        let (ended, left) = end_round(&mut ender, targets, grace, deadline).await;
        report.ended.extend(ended);
        running = left;
    }
    report.left = running;
    report.own = own.into_iter().collect();
    Ok(report)
}

/// Tells the port scans of its variable a `procs.end` finished, however it finishes: a scan under way may still list
/// what it ended, so no later ask joins it (`port_scans.rs`).
struct EndSettled<'a>(&'a str);

impl Drop for EndSettled<'_> {
    fn drop(&mut self) {
        PORT_SCANS.ended(self.0);
    }
}

/// What one scan decides, by index into its rows.
#[derive(Debug, Default, PartialEq)]
struct Plan {
    /// To end, in index order.
    targets: Vec<usize>,
    /// Left alone for `keepArg`: each shared worker and what it started.
    kept: Vec<usize>,
    /// Asked tags this process or an ancestor carries.
    own: BTreeSet<String>,
}

fn kept_workers(
    rows: &[Row],
    me: u32,
    tags: &HashSet<String>,
    keep_arg: Option<&str>,
) -> Vec<usize> {
    keep_arg.map_or_else(Vec::new, |prefix| plan(rows, me, tags, Some(prefix)).kept)
}

/// Which of `rows` to end for `tags`, from this process `me`: a process carrying one of them, unless that tag is this
/// process's or an ancestor's own (the app runs under it), it is a shared worker or one of its descendants, or it is
/// this process, an ancestor or a protected pid.
fn plan(rows: &[Row], me: u32, tags: &HashSet<String>, keep_arg: Option<&str>) -> Plan {
    let lineage = lineage(rows, me);
    let own: BTreeSet<String> = lineage
        .iter()
        .filter_map(|&index| rows[index].tag.clone())
        .filter(|tag| tags.contains(tag))
        .collect();
    let wanted = |row: &Row| {
        row.tag
            .as_ref()
            .is_some_and(|tag| tags.contains(tag) && !own.contains(tag))
    };
    let keepers: Vec<usize> = keep_arg.map_or_else(Vec::new, |prefix| {
        (0..rows.len())
            .filter(|&index| {
                wanted(&rows[index]) && rows[index].args.iter().any(|arg| arg.starts_with(prefix))
            })
            .collect()
    });
    let kept = descendants(rows, &keepers);
    let targets = (0..rows.len())
        .filter(|index| {
            let row = &rows[*index];
            wanted(row)
                && !kept.contains(index)
                && !lineage.contains(index)
                && row.pid != me
                && !PROTECTED.contains(&row.pid)
        })
        .collect();
    Plan {
        targets,
        kept: kept.into_iter().collect(),
        own,
    }
}

/// Whether `parent` started `child`: its id is the child's parent id, and it did not start after the child (Windows
/// gives a dead process's id to a later one, which cannot be the parent of a process older than itself). A start that
/// could not be read does not count against it.
fn begot(parent: &Row, child: &Row) -> bool {
    parent.pid == child.ppid
        && parent.pid != child.pid
        && match (parent.started_ms, child.started_ms) {
            (Some(parent), Some(child)) => parent <= child,
            _ => true,
        }
}

/// `me` and its ancestors, nearest first, by index.
fn lineage(rows: &[Row], me: u32) -> Vec<usize> {
    let by_pid: HashMap<u32, usize> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| (row.pid, index))
        .collect();
    let mut chain = Vec::new();
    let mut at = by_pid.get(&me).copied();
    while let Some(index) = at {
        if chain.contains(&index) {
            break;
        }
        chain.push(index);
        at = by_pid
            .get(&rows[index].ppid)
            .copied()
            .filter(|&parent| begot(&rows[parent], &rows[index]));
    }
    chain
}

fn children_by_parent(rows: &[Row]) -> HashMap<u32, Vec<usize>> {
    let mut children: HashMap<u32, Vec<usize>> = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        children.entry(row.ppid).or_default().push(index);
    }
    children
}

/// `roots` and every process they started, and so on down, by index.
fn descendants(rows: &[Row], roots: &[usize]) -> BTreeSet<usize> {
    let mut found: BTreeSet<usize> = roots.iter().copied().collect();
    if roots.is_empty() {
        return found;
    }
    let children = children_by_parent(rows);
    let mut stack = roots.to_vec();
    while let Some(index) = stack.pop() {
        for &child in children.get(&rows[index].pid).into_iter().flatten() {
            if begot(&rows[index], &rows[child]) && found.insert(child) {
                stack.push(child);
            }
        }
    }
    found
}

/// What a process that is gone left behind, by index: each process whose parent id is `pid`, that started at or after
/// `started_ms` (when the gone one did), and that no process holding `pid` now started. Windows keeps a dead parent's
/// id in its children and hands the id to a later process, which did not start what is older than itself. A start
/// that could not be read never makes an orphan.
#[cfg(any(windows, test))]
fn orphans(rows: &[Row], pid: u32, started_ms: u64) -> Vec<usize> {
    (0..rows.len())
        .filter(|&index| {
            let row = &rows[index];
            row.ppid == pid
                && row.pid != pid
                && row.started_ms.is_some_and(|started| started >= started_ms)
                && !rows
                    .iter()
                    .any(|holder| holder.pid == pid && begot(holder, row))
        })
        .collect()
}

/// How many of the processes Momo started just before a console window showed are named beside it.
#[cfg(any(windows, test))]
const RECENT_NAMED: usize = 8;
/// How much of a command line is named: enough to tell the program and what it was asked.
#[cfg(windows)]
const COMMAND_LINE_UNITS: usize = 1_024;

/// What the processes `roots` started, and so on down, that began at or after `since_ms`: by index, the newest first,
/// `RECENT_NAMED` at most. A start that could not be read is not among them.
#[cfg(any(windows, test))]
fn recent_starts(rows: &[Row], roots: &[u32], since_ms: u64) -> Vec<usize> {
    let roots: Vec<usize> = (0..rows.len())
        .filter(|&index| roots.contains(&rows[index].pid))
        .collect();
    let mut recent: Vec<usize> = descendants(rows, &roots)
        .into_iter()
        .filter(|index| {
            !roots.contains(index)
                && rows[*index]
                    .started_ms
                    .is_some_and(|started| started >= since_ms)
        })
        .collect();
    recent.sort_by_key(|&index| std::cmp::Reverse(rows[index].started_ms));
    recent.truncate(RECENT_NAMED);
    recent
}

#[cfg(windows)]
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsolesParams {
    /// The windows the caller was told of before: each comes back without whose it is.
    known: Vec<u64>,
    /// Momo's own processes (main, its host, this core).
    roots: Vec<u32>,
    env: String,
    /// From when a start counts as just before the window, in ms since the epoch on the caller's clock.
    since_ms: u64,
}

/// One process named beside a console window.
#[cfg(windows)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    pid: u32,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command_line: Option<String>,
}

#[cfg(any(windows, test))]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Attribution {
    ours: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    via_root: Option<usize>,
    #[serde(skip_serializing_if = "String::is_empty")]
    chain: String,
}

#[cfg(any(windows, test))]
fn attribution(rows: &[Row], lineage: &[usize], roots: &[u32], tagged: bool) -> Attribution {
    use std::fmt::Write as _;

    let mut chain = String::new();
    let mut via_root = None;
    for &index in lineage {
        let row = &rows[index];
        if via_root.is_none() {
            via_root = roots.iter().position(|&pid| pid == row.pid);
        }
        if !chain.is_empty() {
            chain.push_str(" < ");
        }
        write!(chain, "{}({})", row.name, row.pid).expect("writing to a String");
    }
    Attribution {
        ours: tagged || via_root.is_some(),
        via_root,
        chain,
    }
}

#[cfg(windows)]
#[derive(Serialize)]
struct ConsoleRow {
    window: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    facts: Option<ConsoleFacts>,
}

#[cfg(windows)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ConsoleFacts {
    pid: u32,
    class: &'static str,
    title: String,
    #[serde(flatten)]
    attribution: Attribution,
    #[serde(skip_serializing_if = "Option::is_none")]
    process: Option<Link>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_cmd: Option<String>,
    /// The session tag in that process's environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    tag: Option<String>,
    /// What `roots` started since `sinceMs`, the newest first.
    #[serde(skip_serializing_if = "Option::is_none")]
    recent: Option<Vec<Link>>,
}

/// `procs.consoles`: the visible console windows of this desktop. A window not in `known` comes with whose it is: its
/// process and that one's ancestors, the tag in its environment, and what `roots` started just before (Windows
/// Terminal shows the console of another program, so its window's own process says nothing of who opened it). The
/// processes are listed only when a window is new: the list costs a handle a process.
#[cfg(windows)]
async fn consoles(params: ConsolesParams) -> Result<Vec<ConsoleRow>, Fault> {
    check_env(&params.env)?;
    blocking(move || {
        let windows = crate::sys::console_windows();
        let known =
            |window: &crate::sys::ConsoleWindow| params.known.contains(&(window.window as u64));
        let rows = if windows.iter().all(known) {
            Vec::new()
        } else {
            Snapshot::take()?.rows
        };
        let command = |index: usize| {
            let line = rows[index].process.as_ref()?.command_line()?;
            Some(String::from_utf16_lossy(
                &line[..line.len().min(COMMAND_LINE_UNITS)],
            ))
        };
        let link = |index: usize| {
            let row = &rows[index];
            Link {
                pid: row.pid,
                name: row.name.clone(),
                started_ms: row.started_ms,
                command_line: command(index),
            }
        };
        let mut recent = None;
        Ok(windows
            .into_iter()
            .map(|window| {
                let handle = window.window as u64;
                if known(&window) {
                    return ConsoleRow {
                        window: handle,
                        facts: None,
                    };
                }
                let chain = lineage(&rows, window.pid);
                let tag = chain
                    .first()
                    .and_then(|&index| rows[index].process.as_ref()?.environment())
                    .and_then(|block| block_tag(&block, &params.env));
                let attribution = attribution(&rows, &chain, &params.roots, tag.is_some());
                let recent = (!attribution.ours).then(|| {
                    recent
                        .get_or_insert_with(|| recent_starts(&rows, &params.roots, params.since_ms))
                        .iter()
                        .copied()
                        .filter(|&index| rows[index].pid != window.pid)
                        .map(link)
                        .collect()
                });
                ConsoleRow {
                    window: handle,
                    facts: Some(ConsoleFacts {
                        pid: window.pid,
                        class: window.class,
                        title: window.title,
                        attribution,
                        process: chain.first().copied().map(link),
                        parent_cmd: chain.get(1).copied().and_then(command),
                        tag,
                        recent,
                    }),
                }
            })
            .collect())
    })
    .await
}

/// Every process of this computer at one moment, each opened to end it where this user may: what `taskkill /t`
/// walks, read without it (which needs WMI). A process is ended through the handle taken here, so a pid that names
/// another process later is never hit.
#[cfg(windows)]
pub struct Snapshot {
    rows: Vec<Row>,
}

#[cfg(windows)]
impl Snapshot {
    pub fn take() -> std::io::Result<Snapshot> {
        let rows = crate::sys::processes(true)?
            .into_iter()
            .map(|entry| Row {
                pid: entry.pid,
                ppid: entry.parent,
                bytes: entry.working_set,
                started_ms: entry.started_ms,
                name: entry.image,
                process: entry.process,
                ..Row::default()
            })
            .collect();
        Ok(Snapshot { rows })
    }

    pub fn pid(&self, index: usize) -> u32 {
        self.rows[index].pid
    }

    /// The process `pid` that started at `started_ms`, if it runs.
    pub fn find(&self, pid: u32, started_ms: u64) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.pid == pid && row.started_ms == Some(started_ms))
    }

    /// What the process `pid` that started at `started_ms` and is gone left behind (`orphans`), of that only the
    /// processes whose command line holds `text`. One whose command line cannot be read is not among them.
    pub fn orphans_holding(&self, pid: u32, started_ms: u64, text: &str) -> Vec<usize> {
        orphans(&self.rows, pid, started_ms)
            .into_iter()
            .filter(|&index| {
                self.rows[index]
                    .process
                    .as_ref()
                    .and_then(crate::sys::Process::command_line)
                    .is_some_and(|line| String::from_utf16_lossy(&line).contains(text))
            })
            .collect()
    }

    /// `root` and every process it started, and so on down, each taken out of the snapshot to end it, the root first.
    /// Empty when the root cannot be opened to end it; a descendant that cannot be is left out.
    pub fn take_tree(&mut self, root: usize) -> Vec<crate::sys::Process> {
        let found = descendants(&self.rows, &[root]);
        let Some(first) = self.rows[root].process.take() else {
            return Vec::new();
        };
        let mut tree = vec![first];
        tree.extend(
            found
                .into_iter()
                .filter_map(|index| self.rows[index].process.take()),
        );
        tree
    }
}

/// A process one round ends.
struct Target {
    pid: u32,
    name: String,
    bytes: u64,
    /// Its tag when scanned: Unix signals the pid only while it still carries it.
    #[cfg(unix)]
    tag: String,
    /// The tag was found, not read (`Row::pinned_start`): signalled only while the pid names a process with that start.
    #[cfg(unix)]
    pinned_start: Option<u64>,
    /// The handle its environment was read through: Windows ends it through that.
    #[cfg(windows)]
    process: crate::sys::Process,
}

impl Target {
    fn of(row: Row) -> Option<Target> {
        Some(Target {
            pid: row.pid,
            name: row.name,
            bytes: row.bytes,
            #[cfg(unix)]
            tag: row.tag?,
            #[cfg(unix)]
            pinned_start: row.pinned_start,
            #[cfg(windows)]
            process: row.process?,
        })
    }

    fn named(self) -> Named {
        Named {
            pid: self.pid,
            name: self.name,
        }
    }
}

/// Asks the targets to end, waits up to `grace` for those asked to go, forces the rest and waits for those forced,
/// never past `deadline`: what ended, and what still runs.
async fn end_round(
    ender: &mut Ender,
    targets: Vec<Target>,
    grace: Duration,
    deadline: Instant,
) -> (Vec<Ended>, Vec<Named>) {
    let asked = ender.ask(&targets);
    let polite_until = deadline.min(Instant::now() + grace);
    while asked.iter().any(|&index| ender.running(&targets[index])) {
        if !sleep_until(polite_until, GRACE_POLL).await {
            break;
        }
    }
    let forced: Vec<bool> = targets.iter().map(|target| ender.force(target)).collect();
    while targets
        .iter()
        .zip(&forced)
        .any(|(target, &forced)| forced && ender.running(target))
    {
        if !sleep_until(deadline, FORCED_POLL).await {
            break;
        }
    }
    let mut ended = Vec::new();
    let mut left = Vec::new();
    for (target, forced) in targets.into_iter().zip(forced) {
        if ender.running(&target) {
            left.push(target.named());
        } else {
            ended.push(Ended {
                pid: target.pid,
                name: target.name,
                bytes: target.bytes,
                forced,
            });
        }
    }
    (ended, left)
}

/// Sleeps `step`, or until `until` when that is sooner; false, without sleeping, once `until` passed.
async fn sleep_until(until: Instant, step: Duration) -> bool {
    let now = Instant::now();
    if now >= until {
        return false;
    }
    tokio::time::sleep(step.min(until - now)).await;
    true
}

/// How a round asks, looks at and forces its targets.
#[cfg(unix)]
struct Ender {
    env: String,
    reader: Reader,
}

#[cfg(unix)]
impl Ender {
    fn new(env: &str) -> Ender {
        Ender {
            env: env.to_owned(),
            reader: Reader::default(),
        }
    }

    /// Whether the target's pid still carries its tag, read again at the point of risk: a pid that exited, became a
    /// zombie or now names another process does not, and is never signalled. One whose tag was found, not read
    /// (macOS hides its environment), counts while the pid names a process with the very start it was found with.
    fn running(&mut self, target: &Target) -> bool {
        match target.pinned_start {
            Some(started) => crate::sys::started_ms(target.pid) == Some(started),
            None => self.reader.tag(target.pid, &self.env).as_deref() == Some(target.tag.as_str()),
        }
    }

    /// SIGTERM to every target still running; the indices of those that got it.
    fn ask(&mut self, targets: &[Target]) -> Vec<usize> {
        (0..targets.len())
            .filter(|&index| {
                self.running(&targets[index]) && crate::sys::signal(targets[index].pid, false)
            })
            .collect()
    }

    /// SIGKILL to the target if it still runs; whether it got it.
    fn force(&mut self, target: &Target) -> bool {
        self.running(target) && crate::sys::signal(target.pid, true)
    }
}

/// How a round asks, looks at and forces its targets.
#[cfg(windows)]
struct Ender;

#[cfg(windows)]
impl Ender {
    fn new(_env: &str) -> Ender {
        Ender
    }

    fn running(&mut self, target: &Target) -> bool {
        !target.process.exited()
    }

    /// `WM_CLOSE` to the targets' windows; the indices of those that had one. A console program cannot be asked, so a
    /// round with only those forces at once.
    fn ask(&mut self, targets: &[Target]) -> Vec<usize> {
        let pids: Vec<u32> = targets.iter().map(|target| target.pid).collect();
        let asked = crate::sys::ask_to_close(&pids);
        (0..targets.len())
            .filter(|&index| asked.contains(&targets[index].pid))
            .collect()
    }

    /// `TerminateProcess` through the handle the target was read through, if it still runs; whether Windows took it.
    fn force(&mut self, target: &Target) -> bool {
        !target.process.exited() && target.process.terminate()
    }
}

/// Every process of this computer with `env`'s value from its environment, and the command line of each whose tag is
/// in `args_of`, with its working folder, its start to the millisecond and whether its output has a reader when
/// `detail`. `timeout_ms` is how long `ps` may run (Linux).
async fn scan(
    env: &str,
    timeout_ms: u64,
    scope: Scope,
    args_of: HashSet<String>,
    detail: bool,
) -> Result<Vec<Row>, Fault> {
    let asked = Asked::Tags {
        tags: args_of,
        detail,
    };
    scan_asked(env, timeout_ms, scope, asked).await
}

/// Which processes a scan reads more of than their tag.
enum Asked {
    /// Those carrying one of `tags`: their arguments, and with `detail` their working folder, whether their output has
    /// a reader and their start to the millisecond.
    Tags { tags: HashSet<String>, detail: bool },
    /// Every one carrying a tag: its arguments and its start to the millisecond, all `procs.ports` needs to pick any
    /// tags' listeners from one scan.
    Starts,
}

impl Asked {
    fn arguments(&self, tag: &str) -> bool {
        match self {
            Asked::Tags { tags, .. } => tags.contains(tag),
            Asked::Starts => true,
        }
    }

    /// Its start to the millisecond, which Windows always reads.
    #[cfg(unix)]
    fn start(&self, tag: &str) -> bool {
        match self {
            Asked::Tags { tags, detail } => *detail && tags.contains(tag),
            Asked::Starts => true,
        }
    }

    /// Its working folder and whether its output has a reader.
    fn output(&self, tag: &str) -> bool {
        match self {
            Asked::Tags { tags, detail } => *detail && tags.contains(tag),
            Asked::Starts => false,
        }
    }
}

/// Every process of this computer with `env`'s value from its environment, and what `asked` names of the tagged ones.
/// `timeout_ms` is how long `ps` may run (Linux).
#[cfg(unix)]
async fn scan_asked(
    env: &str,
    timeout_ms: u64,
    scope: Scope,
    asked: Asked,
) -> Result<Vec<Row>, Fault> {
    #[cfg(not(target_os = "macos"))]
    let (text, now_ms) = (
        crate::memory::ps("pid=,ppid=,rss=,etime=,comm=", timeout_ms, scope).await?,
        crate::clock::wall_ms(),
    );
    #[cfg(target_os = "macos")]
    let _ = (timeout_ms, scope);
    let env = env.to_owned();
    blocking(move || {
        let mut reader = Reader::default();
        #[cfg(not(target_os = "macos"))]
        let mut rows = parse_ps(&text, now_ms);
        #[cfg(target_os = "macos")]
        let mut rows = listed_rows()?;
        #[cfg(target_os = "macos")]
        {
            let mut hidden = Vec::new();
            for (at, row) in rows.iter_mut().enumerate() {
                let (tag, unseen, command) = reader.tag_or_hidden(row.pid, &env);
                row.tag = tag;
                if let Some(command) = command.as_deref().map(str::trim)
                    && !command.is_empty()
                {
                    row.name = command_name(command).to_owned();
                }
                if unseen {
                    hidden.push(at);
                }
            }
            hidden::attribute(&mut rows, &hidden, &env);
        }
        for row in &mut rows {
            #[cfg(not(target_os = "macos"))]
            {
                row.tag = reader.tag(row.pid, &env);
            }
            let Some(tag) = row.tag.as_deref() else {
                continue;
            };
            if asked.arguments(tag) {
                row.args = reader.arguments(row.pid);
            }
            if asked.output(tag) {
                row.output_closed = crate::sys::output_closed(row.pid);
                row.cwd = crate::sys::cwd(row.pid);
            }
            if asked.start(tag)
                && let Some(started_ms) = crate::sys::started_ms(row.pid)
            {
                row.started_ms = Some(started_ms);
            }
        }
        Ok(rows)
    })
    .await
}

/// Every process of this computer as the kernel lists it (`memory::listed`), each named by its executable until its
/// `argv[0]` is read (`scan_asked`).
#[cfg(target_os = "macos")]
fn listed_rows() -> std::io::Result<Vec<Row>> {
    Ok(crate::memory::listed()?
        .into_iter()
        .map(|(pid, process)| Row {
            pid,
            ppid: process.ppid,
            bytes: process.resident_bytes.unwrap_or(0),
            started_ms: process.started_ms,
            name: process.name,
            ..Row::default()
        })
        .collect())
}

/// How long the checks of whose output has a reader may take in one scan: a check waits behind a write another process
/// has in flight on the same pipe (`crate::sys::outputs_closed`).
#[cfg(windows)]
const OUTPUT_CHECK: Duration = Duration::from_secs(2);

/// Every process of this computer with `env`'s value from its environment, and what `asked` names of the tagged ones.
#[cfg(windows)]
async fn scan_asked(
    env: &str,
    _timeout_ms: u64,
    _scope: Scope,
    asked: Asked,
) -> Result<Vec<Row>, Fault> {
    let env = env.to_owned();
    blocking(move || {
        let mut rows: Vec<Row> = crate::sys::processes(true)?
            .into_iter()
            .map(|entry| {
                let tag = entry
                    .process
                    .as_ref()
                    .and_then(crate::sys::Process::environment)
                    .and_then(|block| block_tag(&block, &env));
                let args = match (&entry.process, &tag) {
                    (Some(process), Some(tag)) if asked.arguments(tag) => process
                        .command_line()
                        .map(|line| command_line_args(&line))
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                let cwd = match (&entry.process, &tag) {
                    (Some(process), Some(tag)) if asked.output(tag) => process.current_directory(),
                    _ => None,
                };
                Row {
                    pid: entry.pid,
                    ppid: entry.parent,
                    bytes: entry.working_set,
                    started_ms: entry.started_ms,
                    name: entry.image,
                    tag,
                    args,
                    cwd,
                    process: entry.process,
                    ..Row::default()
                }
            })
            .collect();
        let checked: Vec<usize> = (0..rows.len())
            .filter(|&index| {
                rows[index]
                    .tag
                    .as_deref()
                    .is_some_and(|tag| asked.output(tag))
            })
            .collect();
        if !checked.is_empty() {
            let outputs = checked
                .iter()
                .map(|&index| {
                    let row = &rows[index];
                    row.process
                        .as_ref()
                        .map_or_else(Vec::new, |process| process.outputs(row.pid))
                })
                .collect();
            let closed = crate::sys::outputs_closed(outputs, OUTPUT_CHECK);
            // Only the other end's close puts a Windows pipe in the closing state; there is no half-close of one.
            for (index, closed) in checked.into_iter().zip(closed) {
                rows[index].output_closed = closed.then_some(Peer::Closed);
            }
        }
        Ok(rows)
    })
    .await
}

/// Reads a process's environment and arguments by its pid.
#[cfg(unix)]
#[derive(Default)]
pub struct Reader {
    /// `KERN_PROCARGS2`'s buffer (`KERN_ARGMAX` bytes), kept from one process to the next.
    #[cfg(target_os = "macos")]
    buffer: Vec<u8>,
}

#[cfg(target_os = "macos")]
impl Reader {
    fn procargs(&mut self, pid: u32) -> Option<Procargs<'_>> {
        if self.buffer.is_empty() {
            self.buffer = vec![0; crate::sys::argmax().unwrap_or(1 << 20)];
        }
        parse_procargs(crate::sys::procargs(pid, &mut self.buffer)?)
    }

    fn tag(&mut self, pid: u32, env: &str) -> Option<String> {
        tag_in(self.procargs(pid)?.environment.iter().copied(), env)
    }

    /// `tag`, whether the system hides the process's environment: its arguments read but no environment at all
    /// (macOS 27 for Apple's own programs), and its `argv[0]` (what `ps -o comm=` prints).
    fn tag_or_hidden(&mut self, pid: u32, env: &str) -> (Option<String>, bool, Option<String>) {
        let Some(procargs) = self.procargs(pid) else {
            return (None, false, None);
        };
        let command = procargs
            .arguments
            .first()
            .map(|arg| String::from_utf8_lossy(arg).into_owned());
        if procargs.environment.is_empty() {
            return (None, true, command);
        }
        (
            tag_in(procargs.environment.iter().copied(), env),
            false,
            command,
        )
    }

    pub fn arguments(&mut self, pid: u32) -> Vec<String> {
        self.procargs(pid).map_or_else(Vec::new, |procargs| {
            procargs
                .arguments
                .iter()
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect()
        })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Reader {
    fn tag(&mut self, pid: u32, env: &str) -> Option<String> {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        tag_in(environ.split(|byte| *byte == 0), env)
    }

    pub fn arguments(&mut self, pid: u32) -> Vec<String> {
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            return Vec::new();
        };
        let cmdline = cmdline.strip_suffix(b"\0").unwrap_or(&cmdline);
        if cmdline.is_empty() {
            return Vec::new();
        }
        cmdline
            .split(|byte| *byte == 0)
            .map(|arg| String::from_utf8_lossy(arg).into_owned())
            .collect()
    }
}

/// An explicitly empty current tag still wins over the old one. Custom scan keys stay independent.
fn session_tag<T>(env: &str, mut find: impl FnMut(&str) -> Option<T>) -> Option<T> {
    let current = find(env);
    if current.is_none() && env == SESSION_TAG_ENV {
        find(LEGACY_SESSION_TAG_ENV)
    } else {
        current
    }
}

/// The first matching Unix entry counts, as for getenv. Both keys are read from the same snapshot.
#[cfg(any(unix, test))]
fn tag_in<'a>(entries: impl Iterator<Item = &'a [u8]> + Clone, env: &str) -> Option<String> {
    session_tag(env, |name| {
        entries
            .clone()
            .find_map(|entry| entry.strip_prefix(name.as_bytes())?.strip_prefix(b"="))
    })
    .filter(|value| !value.is_empty())
    .map(|value| String::from_utf8_lossy(value).into_owned())
}

/// The first matching, NUL-terminated entry of the Windows UTF-16 environment block.
#[cfg(any(windows, test))]
fn block_tag(block: &[u16], env: &str) -> Option<String> {
    let lower = |unit: u16| {
        if (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
            unit + 32
        } else {
            unit
        }
    };
    let env = if env.eq_ignore_ascii_case(SESSION_TAG_ENV) {
        SESSION_TAG_ENV
    } else {
        env
    };
    let terminated = &block[..block.iter().rposition(|unit| *unit == 0).unwrap_or(0)];
    session_tag(env, |name| {
        let len = name.encode_utf16().count();
        terminated
            .split(|unit| *unit == 0)
            .take_while(|entry| !entry.is_empty())
            .find_map(|entry| {
                let key = entry.get(..len)?;
                let same = entry.get(len) == Some(&u16::from(b'='))
                    && key
                        .iter()
                        .copied()
                        .map(lower)
                        .eq(name.encode_utf16().map(lower));
                same.then(|| &entry[len + 1..])
            })
    })
    .filter(|value| !value.is_empty())
    .map(String::from_utf16_lossy)
}

/// A Windows command line's arguments, split as the C runtime and `CommandLineToArgvW` split them (the rules of
/// Rust's own `std::env::args` there): the program name ends at the first space or tab outside quotes and has no
/// escapes; after it, a `\` escapes only before a `"`: 2n of them and a quote are n and a toggle of quoting, 2n+1 and
/// a quote are n and a literal quote, and `""` inside quotes is one quote.
#[cfg(any(windows, test))]
fn command_line_args(line: &[u16]) -> Vec<String> {
    const TAB: u16 = 9;
    const SPACE: u16 = 32;
    const QUOTE: u16 = 34;
    const BACKSLASH: u16 = 92;
    let blank = |unit: u16| unit == SPACE || unit == TAB;
    let mut args = Vec::new();
    let mut current = Vec::new();
    let mut quoted = false;
    let mut at = 0;
    while let Some(&unit) = line.get(at) {
        at += 1;
        match unit {
            QUOTE => quoted = !quoted,
            unit if blank(unit) && !quoted => break,
            unit => current.push(unit),
        }
    }
    args.push(String::from_utf16_lossy(&current));
    while line.get(at).is_some_and(|&unit| blank(unit)) {
        at += 1;
    }
    current.clear();
    quoted = false;
    while let Some(&unit) = line.get(at) {
        at += 1;
        match unit {
            unit if blank(unit) && !quoted => {
                args.push(String::from_utf16_lossy(&current));
                current.clear();
                while line.get(at).is_some_and(|&unit| blank(unit)) {
                    at += 1;
                }
            }
            BACKSLASH => {
                let mut count = 1;
                while line.get(at) == Some(&BACKSLASH) {
                    count += 1;
                    at += 1;
                }
                if line.get(at) == Some(&QUOTE) {
                    current.extend(std::iter::repeat_n(BACKSLASH, count / 2));
                    if count % 2 == 1 {
                        current.push(QUOTE);
                        at += 1;
                    }
                } else {
                    current.extend(std::iter::repeat_n(BACKSLASH, count));
                }
            }
            QUOTE if quoted => match line.get(at) {
                Some(&QUOTE) => {
                    current.push(QUOTE);
                    at += 1;
                }
                Some(_) => quoted = false,
                None => break,
            },
            QUOTE => quoted = true,
            unit => current.push(unit),
        }
    }
    if !current.is_empty() || quoted {
        args.push(String::from_utf16_lossy(&current));
    }
    args
}

/// What a `KERN_PROCARGS2` buffer holds: the arguments and the environment, each string without its NUL.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq)]
struct Procargs<'a> {
    arguments: Vec<&'a [u8]>,
    environment: Vec<&'a [u8]>,
}

/// Reads a `KERN_PROCARGS2` buffer: the argument count (a native-endian `i32`), the executable's path and its NUL, NULs
/// up to an aligned start, the arguments, then the environment up to an empty string (the loader's `apple` strings
/// follow). A string the buffer cuts off before its NUL is dropped, so a count past the strings there are leaves the
/// environment empty; a buffer too short for the count or the path is none.
#[cfg(any(target_os = "macos", test))]
fn parse_procargs(buffer: &[u8]) -> Option<Procargs<'_>> {
    let count = usize::try_from(i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?)).ok()?;
    let rest = &buffer[4..];
    let mut at = rest.iter().position(|byte| *byte == 0)?;
    while rest.get(at) == Some(&0) {
        at += 1;
    }
    let tail = &rest[at..];
    let strings: Vec<&[u8]> = match tail.iter().rposition(|byte| *byte == 0) {
        Some(last) => tail[..last].split(|byte| *byte == 0).collect(),
        None => Vec::new(),
    };
    let mut strings = strings.into_iter();
    let arguments = strings.by_ref().take(count).collect();
    let environment = strings.take_while(|string| !string.is_empty()).collect();
    Some(Procargs {
        arguments,
        environment,
    })
}

/// `ps`'s `etime`, `[[dd-]hh:]mm:ss`, in seconds.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn elapsed_secs(etime: &str) -> Option<u64> {
    use crate::memory::digits;
    let (days, clock) = match etime.split_once('-') {
        Some((days, clock)) => (Some(digits::<u64>(days)?), clock),
        None => (None, etime),
    };
    let parts: Vec<u64> = clock.split(':').map(digits).collect::<Option<_>>()?;
    let (hours, minutes, seconds) = match (days, parts.as_slice()) {
        (None, &[minutes, seconds]) => (0, minutes, seconds),
        (_, &[hours, minutes, seconds]) => (hours, minutes, seconds),
        _ => return None,
    };
    days.unwrap_or(0)
        .checked_mul(24)?
        .checked_add(hours)?
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)
}

/// The first whitespace-separated word of `text` and what follows it.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn word(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (end > 0).then(|| text.split_at(end))
}

/// The name `ps -o comm=` gives a process: what follows the last `/` of its command (`argv[0]`), or the whole command
/// when nothing does.
#[cfg(any(unix, test))]
fn command_name(command: &str) -> &str {
    match command.rsplit_once('/') {
        Some((_, name)) if !name.is_empty() => name,
        _ => command,
    }
}

/// `ps -axo pid=,ppid=,rss=,etime=,comm=` (rss in KB; `comm` last, as it may hold spaces, and a path on macOS); a line
/// without the three numbers, an elapsed time and a command is no row. `now_ms` is when `ps` ran.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_ps(text: &str, now_ms: u64) -> Vec<Row> {
    use crate::memory::digits;
    text.lines()
        .filter_map(|line| {
            let (pid, rest) = word(line)?;
            let (ppid, rest) = word(rest)?;
            let (kb, rest) = word(rest)?;
            let (etime, rest) = word(rest)?;
            let command = rest.trim();
            if command.is_empty() {
                return None;
            }
            let name = command_name(command);
            Some(Row {
                pid: digits(pid)?,
                ppid: digits(ppid)?,
                bytes: digits::<u64>(kb)?.checked_mul(1024)?,
                started_ms: elapsed_secs(etime)
                    .and_then(|secs| now_ms.checked_sub(secs.checked_mul(1000)?)),
                name: name.to_owned(),
                ..Row::default()
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command, Stdio};

    use super::*;

    #[cfg(windows)]
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// Random hex, so a test's variable and tags match nothing but what it started.
    fn hex(bytes: usize) -> String {
        let mut random = vec![0; bytes];
        crate::sys::random(&mut random).unwrap();
        random.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn new_env() -> String {
        format!("MOMO_TEST_TAG_{}", hex(6).to_uppercase())
    }

    pub(super) fn new_tag() -> String {
        hex(16)
    }

    /// Run a scenario as its own Momo core. macOS fork watches outlive a test and can claim the next
    /// fixture's detached children. Even with fresh watches, a tagged libtest parent supplies its
    /// own tag before a system binary's process group is consulted when macOS hides its environment.
    pub(super) fn run_core_fixture(test: &str, env: &[(&str, &str)]) {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([test, "--exact", "--ignored", "--nocapture"])
            .env_remove(SESSION_TAG_ENV)
            .env_remove(LEGACY_SESSION_TAG_ENV)
            .envs(env.iter().copied());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = command.output().unwrap();
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && printed.contains("1 passed"),
            "{printed}"
        );
    }

    /// Processes a test started. Whatever of them still runs is ended when the test ends, failed or not: its children
    /// through their handles, a process it found (`strays`) only while it still carries the tag it was found by.
    struct Started {
        env: String,
        children: Vec<Child>,
        strays: Vec<(u32, String)>,
    }

    impl Started {
        fn new(env: &str) -> Started {
            Started {
                env: env.to_owned(),
                children: Vec::new(),
                strays: Vec::new(),
            }
        }

        fn spawn(&mut self, mut command: Command) -> u32 {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            let child = self.launch(&mut command);
            let pid = child.id();
            self.children.push(child);
            pid
        }

        fn launch(&self, command: &mut Command) -> Child {
            // macOS can hide a system binary's environment. Register its group like a real session.
            #[cfg(target_os = "macos")]
            crate::sys::own_group(command);
            let child = command.spawn().unwrap();
            #[cfg(target_os = "macos")]
            if let Some(tag) = command.get_envs().find_map(|(key, value)| {
                (key == self.env.as_str())
                    .then_some(value)
                    .flatten()?
                    .to_str()
            }) {
                hidden::started_leader(&self.env, child.id(), tag);
            }
            child
        }

        fn child(&mut self, pid: u32) -> &mut Child {
            self.children
                .iter_mut()
                .find(|child| child.id() == pid)
                .unwrap()
        }

        fn running(&mut self, pid: u32) -> bool {
            self.child(pid).try_wait().unwrap().is_none()
        }

        fn wait(&mut self, pid: u32) {
            self.child(pid).wait().unwrap();
        }
    }

    impl Drop for Started {
        fn drop(&mut self) {
            for child in &mut self.children {
                let _ = child.kill();
                let _ = child.wait();
            }
            for (pid, tag) in &self.strays {
                end_if_tagged(*pid, &self.env, tag);
            }
        }
    }

    #[cfg(unix)]
    fn end_if_tagged(pid: u32, env: &str, tag: &str) {
        if Reader::default().tag(pid, env).as_deref() == Some(tag) {
            crate::sys::signal(pid, true);
        }
    }

    #[cfg(windows)]
    fn end_if_tagged(pid: u32, env: &str, tag: &str) {
        let Ok(entries) = crate::sys::processes(true) else {
            return;
        };
        for entry in entries {
            if let (true, Some(process)) = (entry.pid == pid, entry.process) {
                let carried = process
                    .environment()
                    .and_then(|block| block_tag(&block, env));
                if carried.as_deref() == Some(tag) {
                    process.terminate();
                }
            }
        }
    }

    /// A process that runs two minutes doing nothing: `sleep`, or on Windows (which has none) `ping`.
    fn long(env: &str, tag: Option<&str>) -> Command {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("ping");
            command.args(["-n", "120", "127.0.0.1"]);
            command
        } else {
            let mut command = Command::new("sleep");
            command.arg("120");
            command
        };
        if let Some(tag) = tag {
            command.env(env, tag);
        }
        command
    }

    fn is_long(name: &str) -> bool {
        name.eq_ignore_ascii_case(if cfg!(windows) { "PING.EXE" } else { "sleep" })
    }

    /// A shell that starts `long` in the background and exits at once, leaving it to the system.
    fn orphaning(env: &str, tag: &str) -> Command {
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "(sleep 120 &) ; exit 0"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new("cmd");
            command.raw_arg(r#"/d /c start "" /b ping -n 120 127.0.0.1"#);
            command
        };
        command.env(env, tag);
        command
    }

    /// A shell whose command line has `arg` and that waits on a `long` it started: a shared worker.
    fn keeping(env: &str, tag: &str, arg: &str) -> Command {
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 120; exit 0", arg]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new("cmd");
            command.raw_arg(format!("/d /c ping -n 120 127.0.0.1 >nul & rem {arg}"));
            command
        };
        command.env(env, tag);
        command
    }

    fn tagged<'a>(rows: &'a [Row], tag: &str) -> Vec<&'a Row> {
        rows.iter()
            .filter(|row| row.tag.as_deref() == Some(tag))
            .collect()
    }

    async fn listed(env: &str) -> Vec<Row> {
        list(
            ListParams {
                env: env.to_owned(),
                timeout_ms: 10_000,
                ..ListParams::default()
            },
            Scope::detached(),
        )
        .await
        .unwrap()
    }

    /// Lists until `ready` holds, for up to 20 s: a process takes a moment to start and to exec.
    async fn listed_until(env: &str, ready: impl Fn(&[Row]) -> bool) -> Vec<Row> {
        let started = Instant::now();
        loop {
            let rows = listed(env).await;
            if ready(&rows) {
                return rows;
            }
            let seen: Vec<&Row> = rows.iter().filter(|row| row.tag.is_some()).collect();
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the list never showed it: {seen:?}"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn ending(env: &str, tags: &[&str], keep_arg: Option<&str>, grace_ms: u64) -> EndParams {
        EndParams {
            env: env.to_owned(),
            tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            keep_arg: keep_arg.map(str::to_owned),
            only: None,
            grace_ms,
            timeout_ms: 30_000,
        }
    }

    /// The pids among `(pid, name)` but the console hosts: Windows starts a `conhost.exe` under every console program,
    /// which inherits its environment, and so its tag, like any child.
    fn but_console_hosts<'a>(named: impl IntoIterator<Item = (u32, &'a str)>) -> BTreeSet<u32> {
        named
            .into_iter()
            .filter(|(_, name)| !name.eq_ignore_ascii_case("conhost.exe"))
            .map(|(pid, _)| pid)
            .collect()
    }

    fn ended_pids(report: &Report) -> BTreeSet<u32> {
        but_console_hosts(
            report
                .ended
                .iter()
                .map(|ended| (ended.pid, ended.name.as_str())),
        )
    }

    #[test]
    fn revoked_worker_cleanup_confirms_its_tag_is_empty_and_leaves_other_sessions_running() {
        run_core_fixture("procs::tests::cleaning_a_revoked_worker", &[]);
    }

    #[tokio::test]
    #[ignore = "run in a fresh core by the revoked worker cleanup test"]
    async fn cleaning_a_revoked_worker() {
        let env = SESSION_TAG_ENV;
        let (mine, other) = (new_tag(), new_tag());
        let mut started = Started::new(env);
        let child = started.spawn(long(env, Some(&mine)));
        let other_child = started.spawn(long(env, Some(&other)));
        let rows = listed_until(env, |rows| {
            rows.iter()
                .any(|r| r.pid == child && r.tag.as_deref() == Some(&mine))
                && rows
                    .iter()
                    .any(|r| r.pid == other_child && r.tag.as_deref() == Some(&other))
        })
        .await;
        assert!(rows.iter().any(|r| r.pid == child));
        assert!(!item_worker_gone(&mine).await);
        // A real adapter waits on its child concurrently. Reap here too: a POSIX zombie still holds its group.
        let reap = async {
            while started.running(child) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (cleaned, reaped) = tokio::join!(
            finish_closed_worker(&mine),
            tokio::time::timeout(Duration::from_secs(8), reap)
        );
        assert!(cleaned && reaped.is_ok());
        assert!(item_worker_gone(&mine).await);
        assert!(!item_worker_gone(&other).await);
    }

    /// The incident's shape: a session's shell started a server and exited, so only the tag still ties the server to
    /// the session.
    #[tokio::test]
    async fn ends_a_tagged_tree_with_an_orphan_and_nothing_else() {
        let env = new_env();
        let (mine, other) = (new_tag(), new_tag());
        let mut started = Started::new(&env);
        let launcher = started.spawn(orphaning(&env, &mine));
        started.wait(launcher);
        let held = started.spawn(long(&env, Some(&mine)));
        let other_pid = started.spawn(long(&env, Some(&other)));
        let untagged = started.spawn(long(&env, None));
        let rows = listed_until(&env, |rows| {
            tagged(rows, &mine)
                .iter()
                .filter(|row| is_long(&row.name))
                .count()
                == 2
                && rows
                    .iter()
                    .any(|row| row.pid == other_pid && is_long(&row.name))
                && rows
                    .iter()
                    .any(|row| row.pid == untagged && is_long(&row.name))
        })
        .await;
        let orphan = tagged(&rows, &mine)
            .into_iter()
            .find(|row| row.pid != held && is_long(&row.name))
            .unwrap()
            .pid;
        started.strays.push((orphan, mine.clone()));
        let row = |pid: u32| rows.iter().find(|row| row.pid == pid).unwrap();
        assert_eq!(row(other_pid).tag.as_deref(), Some(other.as_str()));
        assert_eq!(row(untagged).tag, None);
        let wire = serde_json::to_value(row(held)).unwrap();
        let keys: BTreeSet<&str> = wire
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from(["pid", "ppid", "bytes", "startedMs", "name", "tag"]),
            "{wire}"
        );
        assert_eq!(wire["tag"], mine.as_str());
        assert!(wire["bytes"].as_u64().unwrap() > 0, "{wire}");

        let report = end(ending(&env, &[&mine], None, 2_000), Scope::detached())
            .await
            .unwrap();
        assert_eq!(
            ended_pids(&report),
            BTreeSet::from([held, orphan]),
            "{report:?}"
        );
        let others: BTreeSet<u32> = rows
            .iter()
            .filter(|row| row.pid == untagged || row.tag.as_deref() == Some(other.as_str()))
            .map(|row| row.pid)
            .collect();
        assert!(
            report
                .ended
                .iter()
                .all(|ended| !others.contains(&ended.pid)),
            "{report:?}"
        );
        assert!(
            report.left.is_empty() && report.kept.is_empty() && report.own.is_empty(),
            "{report:?}"
        );
        assert!(!started.running(held));
        assert!(started.running(other_pid) && started.running(untagged));
        assert!(tagged(&listed(&env).await, &mine).is_empty());
    }

    /// A process whose standard output goes to the test (stdin and stderr to the null device): `busy` spins in a loop of
    /// its own and writes nothing; else a shell waiting on a `long` writing to the null device (Windows: `waitfor`,
    /// since `cmd` points its own output at a redirection's target while that command runs).
    #[cfg(any(windows, target_os = "macos"))]
    fn piped(
        started: &mut Started,
        env: &str,
        tag: &str,
        busy: bool,
    ) -> (u32, std::process::ChildStdout) {
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            let script = if busy {
                "while :; do :; done"
            } else {
                "sleep 120 >/dev/null; exit 0"
            };
            command.args(["-c", script, "--token=SYNTH-not-answered"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = if busy {
                let mut command = Command::new("cmd");
                command.raw_arg("/d /c for /l %i in (0,0,1) do @rem --token=SYNTH-not-answered");
                command
            } else {
                let mut command = Command::new("waitfor");
                command.args(["/t", "120", &format!("MomoTestNever{}", hex(4))]);
                command
            };
            command.creation_flags(CREATE_NO_WINDOW);
            command
        };
        command
            .env(env, tag)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = started.launch(&mut command);
        let out = child.stdout.take().unwrap();
        let pid = child.id();
        started.children.push(child);
        (pid, out)
    }

    /// The relaunch's report (20 Nov 2026): the program that read a server's output ended, so each write of it fails.
    /// A list for the tag says so of exactly those processes, measures their CPU and names their working folder, and
    /// never answers their arguments. Linux (tests and CI only) does not tell.
    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn names_what_lost_the_reader_of_its_output_and_how_busy_it_is() {
        let env = new_env();
        let mine = new_tag();
        let mut started = Started::new(&env);
        let (spinning, out) = piped(&mut started, &env, &mine, true);
        drop(out);
        let (quiet, out) = piped(&mut started, &env, &mine, false);
        drop(out);
        let (heard, _kept_out) = piped(&mut started, &env, &mine, false);
        listed_until(&env, |rows| {
            [spinning, quiet, heard]
                .iter()
                .all(|pid| rows.iter().any(|row| row.pid == *pid && row.tag.is_some()))
        })
        .await;
        let rows = list(
            ListParams {
                env: env.clone(),
                timeout_ms: 10_000,
                tags: vec![mine.clone()],
                // The two are compared with each other over the same window, so half a second tells them apart.
                sample_ms: Some(500),
                ..ListParams::default()
            },
            Scope::detached(),
        )
        .await
        .unwrap();
        for row in tagged(&rows, &mine) {
            if is_long(&row.name) {
                started.strays.push((row.pid, mine.clone()));
            }
        }
        let row = |pid: u32| rows.iter().find(|row| row.pid == pid).unwrap();
        let deaf: BTreeSet<u32> = but_console_hosts(
            tagged(&rows, &mine)
                .into_iter()
                .filter(|row| row.output_closed.is_some())
                .map(|row| (row.pid, row.name.as_str())),
        );
        assert_eq!(deaf, BTreeSet::from([spinning, quiet]), "{rows:?}");
        // A pipe whose reader closed.
        assert_eq!(row(quiet).output_closed, Some(Peer::Closed));
        // A busy loop got only 19% of a core on a shared macOS runner. Compare the two
        // processes sampled together; the relaunch policy decides what counts as spinning.
        let busy_cpu = row(spinning).cpu_percent.unwrap();
        let quiet_cpu = row(quiet).cpu_percent.unwrap();
        assert!(busy_cpu > quiet_cpu, "busy {busy_cpu}%, quiet {quiet_cpu}%");
        assert!(quiet_cpu < 50, "{:?}", row(quiet));
        assert_eq!(row(heard).cpu_percent, None);
        let here = std::env::current_dir().unwrap();
        let cwd = std::path::PathBuf::from(row(quiet).cwd.as_deref().unwrap());
        assert_eq!(
            cwd.canonicalize().unwrap(),
            here.canonicalize().unwrap(),
            "{:?}",
            row(quiet)
        );
        let wire = serde_json::to_string(&rows).unwrap();
        assert!(!wire.contains("SYNTH-not-answered"), "{wire}");
        assert!(started.running(spinning) && started.running(quiet));
    }

    /// The hub's finding (20 Nov 2026): on macOS a closed output path is also a process's own `shutdown(SHUT_WR)`, with
    /// its peer alive and reading. A socket pair stands in for the stdout libuv gives a child: the test shuts the
    /// child's end down for writing (a shutdown acts on the socket, which the child shares) and keeps the peer, then
    /// closes the peer.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn tells_a_socket_shut_down_for_writing_from_one_whose_peer_closed() {
        use std::os::unix::net::UnixStream;
        let env = new_env();
        let mine = new_tag();
        let mut started = Started::new(&env);
        let (end, peer) = UnixStream::pair().unwrap();
        let mut command = long(&env, Some(&mine));
        command.stdout(Stdio::from(std::os::fd::OwnedFd::from(
            end.try_clone().unwrap(),
        )));
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let child = started.launch(&mut command);
        let pid = child.id();
        started.children.push(child);
        let detailed = || ListParams {
            env: env.clone(),
            timeout_ms: 10_000,
            tags: vec![mine.clone()],
            ..ListParams::default()
        };
        let closed = || async {
            let rows = list(detailed(), Scope::detached()).await.unwrap();
            rows.iter()
                .find(|row| row.pid == pid)
                .unwrap()
                .output_closed
        };
        listed_until(&env, |rows| {
            rows.iter().any(|row| row.pid == pid && is_long(&row.name))
        })
        .await;
        assert_eq!(closed().await, None, "a connected socket can be written");
        end.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(closed().await, Some(Peer::Open));
        drop(peer);
        assert_eq!(closed().await, Some(Peer::Closed));
    }

    /// `only` ends a process by its id and start, and nothing of the same tag beside it; a start that does not match
    /// (the id now names a later process) ends nothing.
    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn ends_only_the_processes_pinned_by_their_start() {
        let env = new_env();
        let mine = new_tag();
        let mut started = Started::new(&env);
        let (spinning, out) = piped(&mut started, &env, &mine, true);
        drop(out);
        let beside = started.spawn(long(&env, Some(&mine)));
        let detailed = || ListParams {
            env: env.clone(),
            timeout_ms: 10_000,
            tags: vec![mine.clone()],
            ..ListParams::default()
        };
        listed_until(&env, |rows| {
            rows.iter()
                .any(|row| row.pid == beside && is_long(&row.name))
                && rows.iter().any(|row| row.pid == spinning)
        })
        .await;
        let rows = list(detailed(), Scope::detached()).await.unwrap();
        let at = rows
            .iter()
            .find(|row| row.pid == spinning)
            .unwrap()
            .started_ms
            .unwrap();
        let pinned = |started_ms| {
            let mut params = ending(&env, &[&mine], None, 2_000);
            params.only = Some(vec![Pinned {
                pid: spinning,
                started_ms,
            }]);
            params
        };
        let report = end(pinned(at + 1), Scope::detached()).await.unwrap();
        assert!(report.ended.is_empty(), "{report:?}");
        let report = end(pinned(at), Scope::detached()).await.unwrap();
        assert_eq!(
            ended_pids(&report),
            BTreeSet::from([spinning]),
            "{report:?}"
        );
        assert!(!started.running(spinning) && started.running(beside));
        // The start is read the same way every time, or the pin would never match.
        let again = list(detailed(), Scope::detached()).await.unwrap();
        let beside_at = |rows: &[Row]| {
            rows.iter()
                .find(|row| row.pid == beside)
                .unwrap()
                .started_ms
        };
        assert_eq!(beside_at(&rows), beside_at(&again));
    }

    #[tokio::test]
    async fn keeps_a_shared_worker_and_what_it_started() {
        let env = new_env();
        let mine = new_tag();
        let prefix = format!("__momo_test_keep_{}", hex(4));
        let mut started = Started::new(&env);
        let keeper = started.spawn(keeping(&env, &mine, &format!("{prefix}_broker")));
        let sibling = started.spawn(long(&env, Some(&mine)));
        let carries = |row: &Row| row.tag.as_deref() == Some(mine.as_str());
        let rows = listed_until(&env, |rows| {
            rows.iter()
                .any(|row| row.ppid == keeper && is_long(&row.name) && carries(row))
                && rows
                    .iter()
                    .any(|row| row.pid == sibling && is_long(&row.name))
        })
        .await;
        let worker = rows
            .iter()
            .find(|row| row.ppid == keeper && is_long(&row.name))
            .unwrap()
            .pid;
        started.strays.push((worker, mine.clone()));

        let report = end(
            ending(&env, &[&mine], Some(&prefix), 2_000),
            Scope::detached(),
        )
        .await
        .unwrap();
        assert_eq!(
            but_console_hosts(
                report
                    .kept
                    .iter()
                    .map(|kept| (kept.pid, kept.name.as_str()))
            ),
            BTreeSet::from([keeper, worker]),
            "{report:?}"
        );
        assert_eq!(ended_pids(&report), BTreeSet::from([sibling]), "{report:?}");
        assert!(report.left.is_empty(), "{report:?}");
        assert!(started.running(keeper));
        assert!(
            listed(&env)
                .await
                .iter()
                .any(|row| row.pid == worker && carries(row))
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn asks_first_and_forces_only_what_ignores_it() {
        let env = new_env();
        let mine = new_tag();
        let folder = std::env::temp_dir().join(format!("momo-procs-{}", hex(4)));
        std::fs::create_dir_all(&folder).unwrap();
        let (bye, polite_ready, stubborn_ready) = (
            folder.join("bye"),
            folder.join("polite"),
            folder.join("stubborn"),
        );
        let mut started = Started::new(&env);
        let mut polite = Command::new("sh");
        polite
            .args([
                "-c",
                r#"trap 'echo bye > "$1"; exit 0' TERM; sleep 120 & : > "$2"; wait"#,
                "sh",
            ])
            .arg(&bye)
            .arg(&polite_ready)
            .env(&env, &mine);
        let polite = started.spawn(polite);
        let mut stubborn = Command::new("sh");
        stubborn
            .args(["-c", r#"trap '' TERM; : > "$1"; exec sleep 120"#, "sh"])
            .arg(&stubborn_ready)
            .env(&env, &mine);
        let stubborn = started.spawn(stubborn);
        let waiting = Instant::now();
        while !(polite_ready.exists() && stubborn_ready.exists()) {
            assert!(
                waiting.elapsed() < Duration::from_secs(20),
                "the shells never started"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // The stubborn shell takes the whole grace before it is forced; the polite one ends at once on TERM.
        let report = end(ending(&env, &[&mine], None, 500), Scope::detached())
            .await
            .unwrap();
        let said = std::fs::read_to_string(&bye);
        let _ = std::fs::remove_dir_all(&folder);
        let forced = |pid: u32| {
            report
                .ended
                .iter()
                .find(|ended| ended.pid == pid)
                .map(|ended| ended.forced)
        };
        assert_eq!(forced(polite), Some(false), "{report:?}");
        assert_eq!(forced(stubborn), Some(true), "{report:?}");
        assert!(report.left.is_empty(), "{report:?}");
        assert_eq!(said.unwrap(), "bye\n", "the TERM trap did not run");
        assert!(!started.running(polite) && !started.running(stubborn));
    }

    const OWN_ENV: &str = "MOMO_TEST_OWN_ENV";

    /// A tag this process carries is the app's own session: refused whole, though another process carries it too.
    #[test]
    fn refuses_a_tag_this_process_carries() {
        let env = new_env();
        let tag = new_tag();
        run_core_fixture(
            "procs::tests::carrying_its_own_tag",
            &[(OWN_ENV, &env), (&env, &tag)],
        );
    }

    #[tokio::test]
    #[ignore = "run by refuses_a_tag_this_process_carries, in a process that carries the tag"]
    async fn carrying_its_own_tag() {
        let env = std::env::var(OWN_ENV).unwrap();
        let tag = std::env::var(&env).unwrap();
        let mut started = Started::new(&env);
        let held = started.spawn(long(&env, Some(&tag)));
        listed_until(&env, |rows| {
            rows.iter().any(|row| {
                row.pid == held && is_long(&row.name) && row.tag.as_deref() == Some(tag.as_str())
            })
        })
        .await;
        let report = end(ending(&env, &[&tag], None, 0), Scope::detached())
            .await
            .unwrap();
        assert_eq!(report.own, vec![tag.clone()], "{report:?}");
        assert!(
            report.ended.is_empty() && report.left.is_empty(),
            "{report:?}"
        );
        assert!(started.running(held));
    }

    #[tokio::test]
    async fn refuses_what_is_no_variable_name_tag_or_prefix() {
        let tag = new_tag();
        for (env, tag, keep_arg) in [
            ("", tag.as_str(), None),
            ("A=B", tag.as_str(), None),
            ("OK", "0123456789ABCDEF0123456789ABCDEF", None),
            ("OK", "abc", None),
            ("OK", tag.as_str(), Some("")),
        ] {
            let fault = end(ending(env, &[tag], keep_arg, 0), Scope::detached())
                .await
                .unwrap_err();
            assert_eq!(fault.code, "invalid_params", "{env:?} {tag:?} {keep_arg:?}");
        }
        let fault = list(
            ListParams {
                env: String::new(),
                timeout_ms: 1_000,
                ..ListParams::default()
            },
            Scope::detached(),
        )
        .await
        .unwrap_err();
        assert_eq!(fault.code, "invalid_params");
    }

    fn row(pid: u32, ppid: u32, started_ms: u64, tag: Option<&str>) -> Row {
        Row {
            pid,
            ppid,
            bytes: 0,
            started_ms: Some(started_ms),
            name: format!("p{pid}"),
            tag: tag.map(str::to_owned),
            ..Row::default()
        }
    }

    fn at(rows: &[Row], indices: &[usize]) -> Vec<u32> {
        indices.iter().map(|&index| rows[index].pid).collect()
    }

    #[test]
    fn names_what_the_roots_started_lately_the_newest_first() {
        let rows = [
            row(10, 1, 1_000, None),
            row(11, 10, 1_100, None),
            row(12, 11, 9_500, None),
            row(13, 10, 9_800, None),
            row(14, 13, 9_900, None),
            // Somebody else's.
            row(20, 1, 9_950, None),
            // Took the id of a dead child of 10's: it started before 10, so 10 did not start it.
            row(15, 10, 900, None),
        ];
        assert_eq!(
            at(&rows, &recent_starts(&rows, &[10, 99], 9_000)),
            [14, 13, 12]
        );
        assert!(recent_starts(&rows, &[20], 0).is_empty());
    }

    #[test]
    fn attributes_windows_like_the_captured_watch_lines() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("console-attribution.json")).unwrap();
        let roots = [200, 100, 300];
        let project = |links: &[(u32, &str)], tagged| {
            let rows: Vec<_> = links
                .iter()
                .map(|&(pid, name)| Row {
                    pid,
                    name: name.into(),
                    ..Row::default()
                })
                .collect();
            let chain: Vec<_> = (0..rows.len()).collect();
            serde_json::to_value(attribution(&rows, &chain, &roots, tagged)).unwrap()
        };
        assert_eq!(
            project(
                &[
                    (900, "git.exe"),
                    (300, "momo-core.exe"),
                    (200, "node.exe"),
                    (100, "Momo.exe"),
                ],
                false,
            ),
            cases[0]
        );
        assert_eq!(
            project(
                &[(5000, "WindowsTerminal.exe"), (800, "svchost.exe")],
                false
            ),
            cases[1]
        );
        assert_eq!(project(&[(700, "cmd.exe")], true), cases[2]);
        assert_eq!(project(&[], true), cases[3]);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn says_whose_a_console_window_is_only_while_it_is_new() {
        let ask = |known| ConsolesParams {
            known,
            roots: vec![std::process::id()],
            env: new_env(),
            since_ms: 0,
        };
        let first = consoles(ask(Vec::new())).await.unwrap();
        assert!(first.iter().all(|row| row.facts.is_some()));
        let known: Vec<u64> = first.iter().map(|row| row.window).collect();
        let again = consoles(ask(known.clone())).await.unwrap();
        for row in again {
            assert_eq!(row.facts.is_none(), known.contains(&row.window));
        }
    }

    #[test]
    fn refuses_the_tags_of_this_process_and_its_ancestors() {
        let [a, b, c, d] = ["a", "b", "c", "d"].map(|digit| digit.repeat(32));
        let rows = [
            // Took the id of 30's dead parent: it started after 30, so it is no ancestor.
            row(20, 1, 3_000, Some(&c)),
            row(30, 20, 2_000, None),
            row(40, 30, 2_500, Some(&b)),
            // This process.
            row(50, 40, 2_600, Some(&a)),
            row(45, 40, 2_550, Some(&c)),
            row(60, 1, 1_000, Some(&d)),
            row(70, 60, 1_100, Some(&a)),
            row(1, 0, 0, Some(&d)),
        ];
        let tags: HashSet<String> = [&a, &b, &c, &d].map(String::clone).into();
        let plan = plan(&rows, 50, &tags, None);
        assert_eq!(plan.own, BTreeSet::from([a, b]));
        assert_eq!(at(&rows, &plan.targets), [20, 45, 60]);
        assert!(plan.kept.is_empty());
    }

    #[test]
    fn keeps_a_worker_and_its_descendants_but_not_a_reused_id() {
        let tag = "a".repeat(32);
        let mut worker = row(80, 1, 1_000, Some(&tag));
        worker.args = vec!["bun".into(), "__omp_worker_daemon_broker".into()];
        let rows = [
            worker,
            row(81, 80, 1_100, Some(&tag)),
            row(82, 81, 1_200, None),
            // Took the id of a dead child of 80's: it started before 80, so 80 did not start it.
            row(83, 80, 900, Some(&tag)),
            row(84, 1, 1_000, Some(&tag)),
        ];
        let plan = plan(
            &rows,
            50,
            &HashSet::from([tag]),
            Some("__omp_worker_daemon"),
        );
        assert_eq!(at(&rows, &plan.kept), [80, 81, 82]);
        assert_eq!(at(&rows, &plan.targets), [83, 84]);
        assert!(plan.own.is_empty());
    }

    #[test]
    fn finds_what_a_gone_process_left_and_not_what_a_later_holder_of_its_id_started() {
        let left = || {
            let mut unread = row(94, 70, 0, None);
            unread.started_ms = None;
            vec![
                // 70 started at 1 000 and is gone: these are what it left.
                row(90, 70, 1_000, None),
                row(91, 70, 1_500, None),
                // Older than the gone 70: an earlier holder of the id started it.
                row(92, 70, 900, None),
                // Another parent.
                row(93, 71, 1_500, None),
                unread,
            ]
        };
        let rows = left();
        assert_eq!(at(&rows, &orphans(&rows, 70, 1_000)), [90, 91]);

        // A later program took the id 70 at 2 000 and started 95: 90 and 91 are older than it, 95 is its own.
        let mut reused = left();
        reused.push(row(70, 1, 2_000, None));
        reused.push(row(95, 70, 2_100, None));
        assert_eq!(at(&reused, &orphans(&reused, 70, 1_000)), [90, 91]);

        // The process itself still runs: what it started is its own, not left behind.
        let mut running = left();
        running.push(row(70, 1, 1_000, None));
        assert!(orphans(&running, 70, 1_000).is_empty());

        // A holder of the id whose start cannot be read may have started any of them: none is taken for an orphan.
        let mut unknown = row(70, 1, 0, None);
        unknown.started_ms = None;
        let mut held = left();
        held.push(unknown);
        assert!(orphans(&held, 70, 1_000).is_empty());
    }

    fn procargs(count: i32, rest: &[u8]) -> Vec<u8> {
        let mut buffer = count.to_ne_bytes().to_vec();
        buffer.extend_from_slice(rest);
        buffer
    }

    #[test]
    fn reads_procargs2() {
        let full = procargs(
            2,
            b"/bin/sh\0\0\0\0\0sh\0-c\0A=1\0OMP_TAG=abc\0\0executable_path=/bin/sh\0",
        );
        assert_eq!(
            parse_procargs(&full),
            Some(Procargs {
                arguments: vec![b"sh", b"-c"],
                environment: vec![b"A=1", b"OMP_TAG=abc"],
            })
        );
        let cut = procargs(1, b"/bin/sh\0sh\0A=1\0OMP_TAG=ab");
        assert_eq!(
            parse_procargs(&cut),
            Some(Procargs {
                arguments: vec![b"sh"],
                environment: vec![b"A=1"],
            })
        );
        let short = procargs(4, b"/bin/sh\0\0sh\0-c\0");
        assert_eq!(
            parse_procargs(&short),
            Some(Procargs {
                arguments: vec![b"sh", b"-c"],
                environment: vec![],
            })
        );
        let no_environment = procargs(1, b"/bin/sh\0sh\0\0executable_path=/bin/sh\0");
        assert_eq!(
            parse_procargs(&no_environment),
            Some(Procargs {
                arguments: vec![b"sh"],
                environment: vec![],
            })
        );
        assert_eq!(parse_procargs(&[2, 0]), None);
        assert_eq!(parse_procargs(&procargs(1, b"/bin/sh")), None);
        assert_eq!(parse_procargs(&procargs(-1, b"/bin/sh\0sh\0")), None);
        assert_eq!(
            tag_in(
                parse_procargs(&full).unwrap().environment.into_iter(),
                "OMP_TAG"
            ),
            Some("abc".into())
        );
    }

    #[test]
    fn finds_a_tag_among_unix_entries() {
        let entries: [&[u8]; 4] = [b"A=1", b"OMP_TAG=", b"OMP_TAG=abc", b"omp_tag=def"];
        assert_eq!(tag_in(entries.into_iter(), "OMP_TAG"), None);
        assert_eq!(tag_in(entries.into_iter(), "omp_tag"), Some("def".into()));
        assert_eq!(tag_in(entries.into_iter(), "OMP"), None);
        assert_eq!(
            tag_in(b"A=1\0OMP_TAG=abc\0".split(|b| *b == 0), "OMP_TAG"),
            Some("abc".into())
        );
    }

    #[test]
    fn current_tags_take_precedence_even_when_empty() {
        for current in ["", "current"] {
            let entries = format!("{LEGACY_SESSION_TAG_ENV}=old\0{SESSION_TAG_ENV}={current}\0\0");
            let expected = (!current.is_empty()).then(|| current.to_owned());
            let block = entries.encode_utf16().collect::<Vec<_>>();
            assert_eq!(
                tag_in(entries.as_bytes().split(|b| *b == 0), SESSION_TAG_ENV),
                expected
            );
            assert_eq!(block_tag(&block, SESSION_TAG_ENV), expected);
        }
        let block = format!("{LEGACY_SESSION_TAG_ENV}=old\0\0")
            .to_lowercase()
            .encode_utf16()
            .collect::<Vec<_>>();
        assert_eq!(block_tag(&block, "momo_session_tag"), Some("old".into()));
        assert_eq!(block_tag(&block, "CUSTOM_TAG"), None);
    }

    #[test]
    fn finds_a_tag_in_a_windows_block() {
        let units = |text: &str| -> Vec<u16> { text.encode_utf16().collect() };
        let block = units("=C:=C:\\work\0Path=C:\\bin\0omp_tag=abc\0OMP_TAGX=no\0\0");
        assert_eq!(block_tag(&block, "OMP_TAG"), Some("abc".into()));
        assert_eq!(block_tag(&block, "PATH"), Some("C:\\bin".into()));
        assert_eq!(block_tag(&block, "OMP"), None);
        assert_eq!(block_tag(&units("OMP_TAG=\0\0"), "OMP_TAG"), None);
        assert_eq!(block_tag(&units("A=1\0OMP_TAG=ab"), "OMP_TAG"), None);
        assert_eq!(block_tag(&units("\0\0"), "OMP_TAG"), None);
        assert_eq!(block_tag(&[], "OMP_TAG"), None);
    }

    #[test]
    fn splits_a_windows_command_line() {
        let args = |line: &str| command_line_args(&line.encode_utf16().collect::<Vec<_>>());
        assert_eq!(
            args(r#""C:\Program Files\nodejs\node.exe" C:\x\cli.js __omp_worker_daemon_broker"#),
            [
                r"C:\Program Files\nodejs\node.exe",
                r"C:\x\cli.js",
                "__omp_worker_daemon_broker"
            ]
        );
        assert_eq!(args(r#"C:\a\"b c d"#), [r#"C:\a\b c d"#]);
        assert_eq!(args("prog \"a b\"  c\td"), ["prog", "a b", "c", "d"]);
        assert_eq!(
            args(r#"prog "ab\"c" "\\" d"#),
            ["prog", r#"ab"c"#, r"\", "d"]
        );
        assert_eq!(
            args(r#"prog a\\\b d"e f"g h"#),
            ["prog", r"a\\\b", "de fg", "h"]
        );
        assert_eq!(args(r#"prog a\\\"b c d"#), ["prog", r#"a\"b"#, "c", "d"]);
        assert_eq!(
            args(r#"prog a\\\\"b c" d e"#),
            ["prog", r"a\\b c", "d", "e"]
        );
        assert_eq!(args(r#"prog a"b"" c d"#), ["prog", r#"ab" c d"#]);
        assert_eq!(args(r#"prog "" """#), ["prog", "", ""]);
        assert_eq!(args("prog "), ["prog"]);
    }

    #[test]
    fn reads_elapsed_times() {
        assert_eq!(elapsed_secs("05:07"), Some(307));
        assert_eq!(elapsed_secs("1:02:03"), Some(3_723));
        assert_eq!(elapsed_secs("2-01:00:00"), Some(176_400));
        assert_eq!(elapsed_secs("2-01:00"), None);
        assert_eq!(elapsed_secs("01:02:03:04"), None);
        assert_eq!(elapsed_secs("1e3:00"), None);
        assert_eq!(elapsed_secs(""), None);
        assert_eq!(elapsed_secs("99999999999999999999-00:00:00"), None);
    }

    #[test]
    fn reads_each_process_s_listening_ports_once_from_lsof() {
        let ports = crate::sys::parse_lsof_ports(
            "p12\nf20\nn*:3000\nf21\nn[::1]:3000\nn127.0.0.1:9229\np40\nf7\nn*:5173\n",
        );
        assert_eq!(ports.get(&12), Some(&vec![3000, 9229]));
        assert_eq!(ports.get(&40), Some(&vec![5173]));
    }

    #[test]
    fn lists_each_listening_process_by_its_lowest_port_with_its_start() {
        let tag = "a".repeat(32);
        let rows = vec![
            row(30, 1, 3_000, Some(&tag)),
            row(20, 1, 2_000, Some(&tag)),
            row(10, 1, 1_000, Some(&tag)),
        ];
        let ports = HashMap::from([(30, vec![9229, 3000, 3000]), (20, vec![5173]), (10, vec![])]);
        let found = listening(&rows, &ports);
        let read: Vec<(u32, Option<u64>, Vec<u16>)> = found
            .iter()
            .map(|listener| (listener.pid, listener.started_ms, listener.ports.clone()))
            .collect();
        assert_eq!(
            read,
            [
                (30, Some(3_000), vec![3000, 9229]),
                (20, Some(2_000), vec![5173]),
            ]
        );
        assert!(found.iter().all(|listener| listener.tag == tag));
    }

    #[test]
    fn picks_each_tag_s_listeners_from_one_scan() {
        let tags: Vec<String> = (0..10).map(|n| format!("{n:x}").repeat(32)).collect();
        let me = 1;
        let mut rows: Vec<Row> = (0..10u32)
            .map(|n| row(100 + n, me, 1_000 + u64::from(n), Some(&tags[n as usize])))
            .collect();
        // Tag 0's shared worker and what it started, tag 1's own omp (excluded), and a process of nobody's.
        let mut worker = row(200, me, 2_000, Some(&tags[0]));
        worker.args = vec!["bun".into(), format!("{STOCK_WORKER_ARG}broker")];
        rows.extend([
            worker,
            row(201, 200, 2_001, Some(&tags[0])),
            row(300, me, 3_000, Some(&tags[1])),
            row(400, me, 4_000, None),
        ]);
        let mut ports: HashMap<u32, Vec<u16>> = (0..10u16)
            .map(|n| (100 + u32::from(n), vec![3000 + n]))
            .collect();
        ports.extend([
            (200, vec![9000]),
            (201, vec![9001]),
            (300, vec![9002]),
            (400, vec![9003]),
        ]);
        let seen = Listening { rows, ports };
        for (n, tag) in tags.iter().enumerate() {
            let picked = pick(
                &seen,
                me,
                &HashSet::from([tag.clone()]),
                Some(STOCK_WORKER_ARG),
                &[300],
            );
            let read: Vec<(&str, u32, Option<u64>, Vec<u16>)> = picked
                .iter()
                .map(|found| {
                    (
                        found.tag.as_str(),
                        found.pid,
                        found.started_ms,
                        found.ports.clone(),
                    )
                })
                .collect();
            let n16 = u16::try_from(n).unwrap();
            assert_eq!(
                read,
                [(
                    tag.as_str(),
                    100 + u32::from(n16),
                    Some(1_000 + n as u64),
                    vec![3000 + n16]
                )]
            );
        }
        // Without the worker's argument it and what it started are the tag's like any process.
        let all = pick(&seen, me, &HashSet::from([tags[0].clone()]), None, &[]);
        let pids: Vec<u32> = all.iter().map(|found| found.pid).collect();
        assert_eq!(pids, [100, 200, 201]);
    }

    /// The env of each port scan begun, so a test counts its own among those of tests running beside it.
    static PORT_SCANS_BEGUN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    pub(super) fn port_scan_began(env: &str) {
        PORT_SCANS_BEGUN.lock().unwrap().push(env.to_owned());
    }

    #[cfg(any(windows, target_os = "macos"))]
    fn port_scans_of(env: &str) -> usize {
        PORT_SCANS_BEGUN
            .lock()
            .unwrap()
            .iter()
            .filter(|begun| *begun == env)
            .count()
    }

    /// Marks the line `listening_on_a_port` names its port with.
    #[cfg(any(windows, target_os = "macos"))]
    const PORT_LINE: &str = "momo-test-listening=";

    /// A process that listens on a TCP port of its own and names it, for `listeners`' tests: run by them, carrying a
    /// tag. Linux lists no ports (`crate::sys::listening_ports`).
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    #[ignore = "run by ten_tabs_asking_together_are_answered_from_one_scan, carrying a tag"]
    fn listening_on_a_port() {
        use std::io::Write as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut out = std::io::stdout();
        writeln!(out, "\n{PORT_LINE}{port}").unwrap();
        out.flush().unwrap();
        std::thread::sleep(Duration::from_secs(120));
    }

    /// Starts `listening_on_a_port` carrying `tag`; its id and port.
    #[cfg(any(windows, target_os = "macos"))]
    fn serving(started: &mut Started, env: &str, tag: &str) -> (u32, u16) {
        use std::io::BufRead as _;
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "procs::tests::listening_on_a_port",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env_remove(SESSION_TAG_ENV)
            .env_remove(LEGACY_SESSION_TAG_ENV)
            .env(env, tag)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = started.launch(&mut command);
        let pid = child.id();
        let out = std::io::BufReader::new(child.stdout.take().unwrap());
        started.children.push(child);
        for line in out.lines() {
            let line = line.unwrap();
            if let Some((_, port)) = line.split_once(PORT_LINE) {
                return (pid, port.trim().parse().unwrap());
            }
        }
        panic!("the listening process named no port");
    }

    /// Ten tabs asking at once read the computer once, each answered with its own processes' ports only; the pair a
    /// listener is named by ends exactly it, as `end_session_port` does, and an ask after that end scans again.
    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    async fn ten_tabs_asking_together_are_answered_from_one_scan() {
        let env = new_env();
        let tags: Vec<String> = (0..10).map(|_| new_tag()).collect();
        let mut started = Started::new(&env);
        let first = serving(&mut started, &env, &tags[0]);
        let second = serving(&mut started, &env, &tags[1]);
        let quiet = started.spawn(long(&env, Some(&tags[2])));
        listed_until(&env, |rows| {
            [first.0, second.0, quiet]
                .iter()
                .all(|pid| rows.iter().any(|row| row.pid == *pid && row.tag.is_some()))
        })
        .await;
        let asks = tags.iter().map(|tag| {
            listeners(
                &env,
                std::slice::from_ref(tag),
                Some(STOCK_WORKER_ARG),
                &[],
                10_000,
                Scope::detached(),
            )
        });
        let answers = futures_util::future::join_all(asks).await;
        assert_eq!(port_scans_of(&env), 1);
        let read: Vec<Vec<(String, u32, Vec<u16>)>> = answers
            .into_iter()
            .map(|answer| {
                answer
                    .unwrap()
                    .into_iter()
                    .map(|found| (found.tag, found.pid, found.ports))
                    .collect()
            })
            .collect();
        let mut expected: Vec<Vec<(String, u32, Vec<u16>)>> = vec![Vec::new(); 10];
        expected[0] = vec![(tags[0].clone(), first.0, vec![first.1])];
        expected[1] = vec![(tags[1].clone(), second.0, vec![second.1])];
        assert_eq!(read, expected);

        let listed = listeners(&env, &tags[..1], None, &[], 10_000, Scope::detached())
            .await
            .unwrap();
        let at = listed[0].started_ms.unwrap();
        let pinned = |started_ms| {
            let mut params = ending(&env, &[&tags[0]], None, 2_000);
            params.only = Some(vec![Pinned {
                pid: first.0,
                started_ms,
            }]);
            params
        };
        let report = end(pinned(at + 1), Scope::detached()).await.unwrap();
        assert!(report.ended.is_empty(), "{report:?}");
        let report = end(pinned(at), Scope::detached()).await.unwrap();
        assert_eq!(ended_pids(&report), BTreeSet::from([first.0]), "{report:?}");
        assert!(!started.running(first.0) && started.running(second.0));
        let scans = port_scans_of(&env);
        let after = listeners(&env, &tags[..2], None, &[], 10_000, Scope::detached())
            .await
            .unwrap();
        assert_eq!(port_scans_of(&env), scans + 1);
        let pids: Vec<u32> = after.iter().map(|found| found.pid).collect();
        assert_eq!(pids, [second.0]);
    }

    #[test]
    fn reads_ps_lines() {
        let text = "  612     1  20480    01:02:03 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome  \n\
                    45 612 8 00:05 sleep\n\
                    46 612 8 later node\n\
                    1 0 4\n\
                    x 1 4 00:01 sh\r\n";
        let rows = parse_ps(text, 10_000_000);
        let read: Vec<(u32, u32, u64, Option<u64>, &str)> = rows
            .iter()
            .map(|row| {
                (
                    row.pid,
                    row.ppid,
                    row.bytes,
                    row.started_ms,
                    row.name.as_str(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                (
                    612,
                    1,
                    20_480 * 1024,
                    Some(10_000_000 - 3_723_000),
                    "Google Chrome"
                ),
                (45, 612, 8 * 1024, Some(10_000_000 - 5_000), "sleep"),
                (46, 612, 8 * 1024, None, "node"),
            ]
        );
    }

    /// A scan on macOS lists the processes in this process: `ps` is not started.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn scans_without_starting_a_program() {
        use std::sync::atomic::Ordering;
        let before = crate::memory::PROGRAM_RUNS.load(Ordering::SeqCst);
        let env = new_env();
        scan(&env, 10_000, Scope::detached(), HashSet::new(), false)
            .await
            .unwrap();
        assert_eq!(crate::memory::PROGRAM_RUNS.load(Ordering::SeqCst), before);
    }

    /// The scan names a process as `ps -o comm=` did, by its `argv[0]`, and says what `ps` said of its parent and
    /// start, the start to the millisecond.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn scans_what_ps_prints() {
        use std::os::unix::process::CommandExt;
        let mut child = Command::new("/bin/sleep")
            .arg0("/renamed/-sleeper")
            .arg("30")
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let output = Command::new("/bin/ps")
            .args(["-o", "pid=,ppid=,rss=,etime=,comm=", "-p", &pid.to_string()])
            .output();
        let printed = output.map(|output| {
            parse_ps(
                &String::from_utf8_lossy(&output.stdout),
                crate::clock::wall_ms(),
            )
        });
        let rows = scan(&new_env(), 10_000, Scope::detached(), HashSet::new(), false).await;
        let kernel_start = crate::sys::started_ms(pid);
        child.kill().unwrap();
        child.wait().unwrap();
        let printed = printed.unwrap().pop().unwrap();
        let rows = rows.unwrap();
        let row = rows.iter().find(|row| row.pid == pid).unwrap();
        assert_eq!(
            (row.name.as_str(), row.ppid),
            (printed.name.as_str(), printed.ppid)
        );
        assert_eq!(
            (row.name.as_str(), row.ppid),
            ("-sleeper", std::process::id())
        );
        assert!(row.bytes > 0, "{row:?}");
        assert!(kernel_start.is_some() && row.started_ms == kernel_start);
        let elapsed = row
            .started_ms
            .unwrap()
            .abs_diff(printed.started_ms.unwrap());
        assert!(elapsed <= 2_000, "{row:?} {printed:?}");
    }
}
