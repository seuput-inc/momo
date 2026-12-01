//! The session tag of a process whose environment macOS hides (macOS 27: `KERN_PROCARGS2` gives Apple's own programs,
//! `/bin/sleep`, `/bin/sh`, `/bin/zsh`, only their arguments). Such a process is a session's when, of this user, it
//! was started by one of the session's processes (`begot`, read while that parent runs), it is in the process group
//! of a session's omp (the core starts every omp as the leader of a group of its own, `sys::own_group`, and a group's
//! id is not given to another group while any process of it runs), or an earlier scan found it so by its id and start.
//! What is found is kept by id and start, so the same process still counts once its parent is gone (a closed session's
//! leftovers). A process found this way is ended only while its id still names a process with that start
//! (`Ender::running`), never by its id alone.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use super::{Row, begot};

/// (variable, group id) → (when its leader started, the tag): the groups session omps lead.
type Groups = HashMap<(String, u32), (u64, String)>;
/// (variable, pid) → (when it started, the tag): hidden processes found to be a session's.
type Found = HashMap<(String, u32), (u64, String)>;

static GROUPS: LazyLock<Mutex<Groups>> = LazyLock::new(Mutex::default);
static FOUND: LazyLock<Mutex<Found>> = LazyLock::new(Mutex::default);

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
        locked(&GROUPS).insert((env.to_owned(), pid), (started, tag.to_owned()));
    }
}

/// Gives each row of `hidden` (indices into `rows` whose environment the system hides) the tag it belongs to, if any:
/// see the module's documentation. Each one tagged here carries its start in `pinned_start` and `started_ms`.
pub(super) fn attribute(rows: &mut [Row], hidden: &[usize], env: &str) {
    let uid = crate::sys::own_uid();
    let mut groups = locked(&GROUPS);
    let mut found = locked(&FOUND);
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
                groups.insert(key, (started, tag.clone()));
            }
            _ => {
                if groups.get(&key).is_some_and(|(at, _)| *at != started) {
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
                        .filter(|(leader_start, _)| started >= *leader_start)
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
}
