//! A SIGKILL in the shell log can shorten the wait for an independently
//! verified, abandoned slot. It never supplies paths or deletion authority.
use super::{Entry, WORKER_PRESSURE_TTL};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read},
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct Killed(BTreeMap<u32, (SystemTime, SystemTime)>);

impl Killed {
    pub(super) fn read(profile: &Path) -> Option<Self> {
        // tauri-shell/src/log.rs rotates at 4 MiB. Incomplete or rotated
        // evidence just leaves the ordinary grace period in force.
        const LIMIT: u64 = 8 << 20;
        let entry = Entry::at(profile, Path::new("tauri-shell.jsonl"), false).ok()?;
        let file = entry.file(false).ok()?;
        let meta = file.metadata().ok()?;
        if meta.uid() != crate::sys::own_uid()
            || meta.nlink() != 1
            || meta.mode() & 0o022 != 0
            || meta.len() > LIMIT
        {
            return None;
        }
        let mut epoch = None;
        let mut active = BTreeMap::new();
        let mut pids = BTreeSet::new();
        let mut killed = Self::default();
        for line in BufReader::new(file.take(LIMIT)).lines() {
            let row: serde_json::Value = serde_json::from_str(&line.ok()?).ok()?;
            let event = row["event"].as_str()?;
            if matches!(event, "shell.started" | "shell.ended" | "log.dropped") {
                // Both 't' and core generations start over with each shell.
                epoch = None;
                active.clear();
                if event == "shell.started" {
                    let start = row["at"].as_u64()?.checked_sub(row["t"].as_u64()?)?;
                    epoch = UNIX_EPOCH.checked_add(Duration::from_millis(start));
                }
                continue;
            }
            let Some(epoch) = epoch else { continue };
            if !matches!(event, "core.started" | "core.ended") {
                continue;
            }
            let at = epoch.checked_add(Duration::from_millis(row["t"].as_u64()?))?;
            let generation = row["generation"].as_u64()?;
            if event == "core.started" {
                let pid = u32::try_from(row["pid"].as_u64()?).ok()?;
                if !pids.insert(pid) || active.insert(generation, (pid, at)).is_some() {
                    return None;
                }
            } else if let Some((pid, started)) = active.remove(&generation)
                && row["signal"] == "SIGKILL"
                && row["code"].is_null()
                && started < at
            {
                killed.0.insert(pid, (started, at));
            }
        }
        Some(killed)
    }

    pub(super) fn cutoff(&self, path: &Path, pid: u32, now: SystemTime) -> Option<SystemTime> {
        let &(started, ended) = self.0.get(&pid)?;
        if crate::sys::alive(pid) || now.duration_since(ended).ok()? < WORKER_PRESSURE_TTL {
            return None;
        }
        let meta = path.symlink_metadata().ok()?;
        let birth = meta.created().ok()?;
        (meta.is_dir() && started <= birth && birth <= ended).then_some(ended)
    }
}
