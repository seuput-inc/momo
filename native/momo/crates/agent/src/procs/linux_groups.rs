//! Linux CI uses procfs to identify the actual provider process groups it starts.
use std::collections::HashMap;
use std::io;
use std::sync::{LazyLock, Mutex};

type Groups = HashMap<u32, (u64, String)>;
static GROUPS: LazyLock<Mutex<Groups>> = LazyLock::new(Default::default);

fn identity(pid: u32) -> io::Result<(u32, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // Field 2 (comm) can contain spaces and closing parentheses. Numeric fields follow its final ')'.
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut fields = stat
        .rsplit_once(')')
        .ok_or_else(invalid)?
        .1
        .split_whitespace();
    let group = fields
        .nth(2)
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    let start = fields
        .nth(16)
        .and_then(|s| s.parse().ok())
        .ok_or_else(invalid)?;
    Ok((group, start))
}

pub(super) fn started(pid: u32, tag: &str) {
    if let Ok((group, start)) = identity(pid)
        && group == pid
    {
        let mut groups = GROUPS.lock().unwrap_or_else(|p| p.into_inner());
        groups.retain(|pid, _| crate::sys::group_empty(*pid).ok() != Some(true));
        groups.insert(pid, (start, tag.into()));
    }
}

pub(super) fn worker_groups(tag: &str) -> Vec<(u32, u64)> {
    GROUPS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter_map(|(&pid, (start, owner))| (owner == tag).then_some((pid, *start)))
        .collect()
}

pub(super) fn same_group(pid: u32, start: u64) -> io::Result<bool> {
    match identity(pid) {
        Ok(now) => Ok(now == (pid, start)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
    }
}
