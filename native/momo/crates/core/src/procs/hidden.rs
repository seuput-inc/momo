//! The session tag of a process whose environment macOS hides (macOS 27: `KERN_PROCARGS2` gives Apple's own programs,
//! `/bin/sleep`, `/bin/sh`, `/bin/zsh`, only their arguments). Such a process is a session's when, of this user, it
//! was started by one of the session's processes (`begot`, read while that parent runs), it is in the process group
//! of a session's omp (the core starts every omp as the leader of a group of its own, `sys::own_group`, and a group's
//! id is not given to another group while any process of it runs), or an earlier scan found it so by its id and start.
//! What is found is kept by id and start, so the same process still counts once its parent is gone (a closed session's
//! leftovers). A process found this way is ended only while its id still names a process with that start
//! (`Ender::running`), never by its id alone.
//!
//! A program a session's short-lived child starts detached (`spawn(..., {detached: true}).unref()`: a group and session
//! of its own) whose starter and leader end before any scan is in none of those: its parent is the system by then. So
//! every tagged process seen (a session's omp as the core starts it, and each tagged one a scan reads) is watched with
//! a kqueue for the processes it starts (`sys::ProcEvents`; macOS refuses `NOTE_TRACK`): when the kernel says one
//! forked, its children are listed at once and each is recorded by its id and start under the tag, and watched in
//! turn. Each one watched also has its kernel unique id recorded (`sys::unique_ids`, never given twice), and a process
//! keeps its starter's unique id after launchd takes it over, so a scan still finds a program whose starter ended
//! before the watcher listed it: its starter's unique id is a session's. A child of another user, or one that started
//! before its parent, is never recorded.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::{Row, begot};

/// (variable, group id) → (when its leader started, the tag): the groups session omps lead.
/// The flag is true only for leaders started directly by this core.
type Groups = HashMap<(String, u32), (u64, String, bool)>;
/// (variable, pid) → (when it started, the tag): hidden processes found to be a session's.
type Found = HashMap<(String, u32), (u64, String)>;

static GROUPS: LazyLock<Mutex<Groups>> = LazyLock::new(Mutex::default);
static FOUND: LazyLock<Mutex<Found>> = LazyLock::new(Mutex::default);
/// pid → (when it started, variable, tag): the session processes watched for what they start.
type Watched = HashMap<u32, (u64, String, String)>;

static WATCHED: LazyLock<Mutex<Watched>> = LazyLock::new(Mutex::default);
/// Kernel unique id → (variable, tag): the session processes watched, kept after they end, since what they started
/// names them by it. The oldest go first past `MAX_LINEAGE`.
#[derive(Default)]
struct Lineage {
    tags: HashMap<u64, (String, String)>,
    order: std::collections::VecDeque<u64>,
}

const MAX_LINEAGE: usize = 50_000;

static LINEAGE: LazyLock<Mutex<Lineage>> = LazyLock::new(Mutex::default);

/// `pid` (a session's, `tag`) is named by its unique id from now on.
fn remember_lineage(env: &str, pid: u32, tag: &str) {
    let Some((unique, _)) = crate::sys::unique_ids(pid) else {
        return;
    };
    let mut lineage = locked(&LINEAGE);
    if lineage.tags.contains_key(&unique) {
        return;
    }
    if lineage.order.len() >= MAX_LINEAGE
        && let Some(oldest) = lineage.order.pop_front()
    {
        lineage.tags.remove(&oldest);
    }
    lineage.order.push_back(unique);
    lineage
        .tags
        .insert(unique, (env.to_owned(), tag.to_owned()));
}

/// The kqueue every watched process is on, and the one thread that waits on it; none when the system gave none.
static EVENTS: LazyLock<Option<std::sync::Arc<crate::sys::ProcEvents>>> = LazyLock::new(|| {
    let events = std::sync::Arc::new(crate::sys::ProcEvents::new()?);
    let waiting = events.clone();
    std::thread::Builder::new()
        .name("procs-forks".into())
        .spawn(move || {
            loop {
                for event in waiting.wait() {
                    match event {
                        crate::sys::ProcEvent::Forked(pid) => adopt(&waiting, pid),
                        crate::sys::ProcEvent::Exited(pid) => {
                            locked(&WATCHED).remove(&pid);
                        }
                    }
                }
            }
        })
        .ok()?;
    Some(events)
});

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The core started `pid` (a tab's omp) with `tag` in `env`, as the leader of a group of its own.
pub(crate) fn started_leader(env: &str, pid: u32, tag: &str) {
    if let Some((group, _, started)) = crate::sys::group_owner_start(pid)
        && group == pid
    {
        locked(&GROUPS).insert((env.to_owned(), pid), (started, tag.to_owned(), true));
        watch(env, pid, tag, started);
    }
}

/// Only process groups learned under this session tag; a reused leader PID never identifies the old group.
pub(super) fn worker_groups(tag: &str) -> Vec<(u32, u64)> {
    locked(&GROUPS)
        .iter()
        .filter_map(|((name, group), (start, owner, spawned))| {
            (*spawned && name == super::SESSION_TAG_ENV && owner == tag).then_some((*group, *start))
        })
        .collect()
}

pub(super) fn same_group(group: u32, start: u64) -> std::io::Result<bool> {
    match crate::sys::group_owner_start(group) {
        Some((pid, _, now)) => Ok(pid == group && now == start),
        None if !crate::sys::alive(group) => Ok(true),
        None => Err(std::io::Error::other(
            "Cannot verify the process group leader.",
        )),
    }
}

/// Watches `pid` (started at `started`, a process of the session `tag`) for the processes it starts, and records the
/// ones it already has. Nothing when it is already watched with that start or cannot be watched.
fn watch(env: &str, pid: u32, tag: &str, started: u64) {
    let Some(events) = EVENTS.as_ref() else {
        return;
    };
    {
        let mut watched = locked(&WATCHED);
        if watched.get(&pid).is_some_and(|(at, _, _)| *at == started) {
            return;
        }
        watched.insert(pid, (started, env.to_owned(), tag.to_owned()));
    }
    remember_lineage(env, pid, tag);
    if !events.watch(pid) {
        locked(&WATCHED).remove(&pid);
        return;
    }
    adopt(events, pid);
}

/// The watched `parent` started processes: each child of it now, of this user and started no earlier than it, is the
/// parent's session's, recorded by its id and start, and watched in turn.
fn adopt(events: &crate::sys::ProcEvents, parent: u32) {
    let Some((parent_start, env, tag)) = locked(&WATCHED).get(&parent).cloned() else {
        return;
    };
    // The parent's id may name another process by now: it must still have the start it was watched with.
    if crate::sys::group_owner_start(parent).map(|(_, _, at)| at) != Some(parent_start) {
        return;
    }
    let uid = crate::sys::own_uid();
    for child in crate::sys::child_pids(parent) {
        let Some((_, owner, started)) = crate::sys::group_owner_start(child) else {
            continue;
        };
        if owner != uid || started < parent_start {
            continue;
        }
        if locked(&WATCHED)
            .get(&child)
            .is_some_and(|(at, _, _)| *at == started)
        {
            continue;
        }
        locked(&FOUND).insert((env.clone(), child), (started, tag.clone()));
        {
            let mut watched = locked(&WATCHED);
            watched.insert(child, (started, env.clone(), tag.clone()));
        }
        remember_lineage(&env, child, &tag);
        if !events.watch(child) {
            locked(&WATCHED).remove(&child);
            continue;
        }
        adopt(events, child);
    }
}

/// Gives each row of `hidden` (indices into `rows` whose environment the system hides) the tag it belongs to, if any:
/// see the module's documentation. Each one tagged here carries its start in `pinned_start` and `started_ms`.
pub(super) fn attribute(rows: &mut [Row], hidden: &[usize], env: &str) {
    let facts = learn(rows, hidden, env);
    // Every tagged process of this user is watched for what it starts (outside the locks `learn` holds).
    let uid = crate::sys::own_uid();
    for row in rows.iter() {
        if let (Some(tag), Some(&(_, owner, started))) = (&row.tag, facts.get(&row.pid))
            && owner == uid
        {
            watch(env, row.pid, tag, started);
        }
    }
}

/// `attribute` under the locks; the group, owner and start of each row it read.
fn learn(rows: &mut [Row], hidden: &[usize], env: &str) -> HashMap<u32, (u32, u32, u64)> {
    let uid = crate::sys::own_uid();
    let mut groups = locked(&GROUPS);
    let mut found = locked(&FOUND);
    let lineage = locked(&LINEAGE);
    // A tagged leader of its own group seen now is learned; one whose id now names another start is forgotten.
    let mut facts: HashMap<u32, (u32, u32, u64)> = HashMap::new();
    for row in rows.iter() {
        if let Some(read) = crate::sys::group_owner_start(row.pid) {
            facts.insert(row.pid, read);
        }
    }
    for row in rows.iter() {
        let Some(&(group, _, started)) = facts.get(&row.pid) else {
            continue;
        };
        let key = (env.to_owned(), row.pid);
        match (&row.tag, group == row.pid) {
            (Some(tag), true) if row.pinned_start.is_none() => {
                let spawned = groups
                    .get(&key)
                    .is_some_and(|(at, owner, spawned)| *at == started && owner == tag && *spawned);
                groups.insert(key, (started, tag.clone(), spawned));
            }
            _ => {
                if groups.get(&key).is_some_and(|(at, _, _)| *at != started) {
                    groups.remove(&key);
                }
            }
        }
    }
    // A group no process of which runs now is gone: its id may be given to another.
    groups.retain(|(name, leader), _| {
        name != env || facts.values().any(|(group, _, _)| group == leader)
    });
    found.retain(|(name, pid), (started, _)| {
        name != env || facts.get(pid).is_some_and(|(_, _, now)| now == started)
    });
    let index: HashMap<u32, usize> = rows
        .iter()
        .enumerate()
        .map(|(at, row)| (row.pid, at))
        .collect();
    // Parents before children: repeat until nothing new is found.
    let mut open: Vec<usize> = hidden
        .iter()
        .copied()
        .filter(|&at| rows[at].tag.is_none())
        .collect();
    loop {
        let mut learned = false;
        open.retain(|&at| {
            let pid = rows[at].pid;
            let Some(&(group, owner, started)) = facts.get(&pid) else {
                return false;
            };
            if owner != uid {
                return false;
            }
            let key = (env.to_owned(), pid);
            let tag = found
                .get(&key)
                .filter(|(at_start, _)| *at_start == started)
                .map(|(_, tag)| tag.clone())
                .or_else(|| {
                    let parent = index.get(&rows[at].ppid).copied()?;
                    begot(&rows[parent], &rows[at])
                        .then(|| rows[parent].tag.clone())
                        .flatten()
                })
                .or_else(|| {
                    groups
                        .get(&(env.to_owned(), group))
                        .filter(|(leader_start, _, _)| started >= *leader_start)
                        .map(|(_, tag, _)| tag.clone())
                })
                .or_else(|| {
                    // Started by a session's process that ended since (its parent is launchd's by now).
                    let (_, parent) = crate::sys::unique_ids(pid)?;
                    lineage
                        .tags
                        .get(&parent)
                        .filter(|(name, _)| name == env)
                        .map(|(_, tag)| tag.clone())
                });
            let Some(tag) = tag else {
                return true;
            };
            found.insert(key, (started, tag.clone()));
            let row = &mut rows[at];
            row.tag = Some(tag);
            row.pinned_start = Some(started);
            row.started_ms = Some(started);
            learned = true;
            false
        });
        if !learned || open.is_empty() {
            break;
        }
    }
    facts
}
