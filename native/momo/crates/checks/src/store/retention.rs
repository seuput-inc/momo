//! The CLI and disk care share the same expiration decision. Inspect only
//! generated, flat run directories. The journal never supplies a parent.
use super::{
    DAY_MS, IdleLock, Run, Store, generated_id, modified_ms, open_plain_file, plain_metadata,
    plain_parents, same_file,
};
use crate::{
    open_files::{RootId, identity},
    sys,
};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

/// One held lock per run. Bound descriptor use and the age of a shared
/// process snapshot without querying every open file once per journal.
const SNAPSHOT_RUNS: usize = 64;

fn folder(path: &Path) -> Option<File> {
    if !plain_parents(path) {
        return None;
    }
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
        .ok()
}

struct Record<'a> {
    run: &'a Run,
    path: PathBuf,
    dir: Metadata,
    files: BTreeMap<String, Metadata>,
    lock: IdleLock,
}

impl<'a> Record<'a> {
    fn inspect(store: &Store, run: &'a Run, device: u64, cutoff: u64) -> Option<Self> {
        let lock = store.idle_lock(run)?;
        let path = store.run_dir(&run.id);
        let dir = plain_metadata(&path)?;
        if !dir.is_dir()
            || dir.dev() != device
            || dir.uid() != sys::own_uid()
            || modified_ms(&dir)? > cutoff
        {
            return None;
        }
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(&path).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().into_string().ok()?;
            if !matches!(
                name.as_str(),
                "alive"
                    | "child"
                    | "cancel"
                    | "inputs.tsv"
                    | "log"
                    | "outputs.sha256"
                    | "results.jsonl"
                    | "reused.jsonl"
                    | "run.json"
                    | "test-list.txt"
                    | "verdict.json"
                    | "verdict.txt"
            ) {
                return None;
            }
            let meta = plain_metadata(&entry.path())?;
            if !meta.is_file()
                || meta.dev() != device
                || meta.nlink() != 1
                || meta.uid() != dir.uid()
                || modified_ms(&meta)? > cutoff
            {
                return None;
            }
            files.insert(name, meta);
        }
        if !files.contains_key("log")
            || !files.contains_key("run.json")
            || !same_file(files.get("alive")?, &lock.0.metadata().ok()?)
        {
            return None;
        }
        Some(Self {
            run,
            path,
            dir,
            files,
            lock,
        })
    }

    fn recheck(&self, store: &Store, held: &HashSet<RootId>, cutoff: u64) -> Option<File> {
        let dir = folder(&self.path)?;
        if !same_file(&self.dir, &dir.metadata().ok()?)
            || held.contains(&identity(self.dir.dev(), self.dir.ino()))
        {
            return None;
        }
        for (name, meta) in &self.files {
            if held.contains(&identity(meta.dev(), meta.ino()))
                || !same_file(meta, &plain_metadata(&self.path.join(name))?)
            {
                return None;
            }
        }
        let current = store.read(&self.run.id)?;
        if current.key != self.run.key
            || !current.valid_key()
            || !current.finished_by(cutoff)
            || !sys::group_gone(current.pid)
        {
            return None;
        }
        if let Some(child) = self.files.get("child") {
            let file = open_plain_file(&self.path.join("child"))?;
            if !same_file(child, &file.metadata().ok()?)
                || !sys::group_gone(io::read_to_string(file.take(32)).ok()?.parse().ok()?)
            {
                return None;
            }
        }
        Some(dir)
    }

    fn remove(&self, parent: &File, dir: &File, cancelled: &impl Fn() -> bool) -> Option<u64> {
        let mut bytes = 0;
        // Never reuse a success after a partial removal of its evidence.
        // Keep the lock until the last file has gone.
        for name in std::iter::once("run.json")
            .chain(
                self.files
                    .keys()
                    .map(String::as_str)
                    .filter(|name| !matches!(*name, "run.json" | "alive")),
            )
            .chain(["alive"])
        {
            let expected = self.files.get(name)?;
            if cancelled() || !sys::unlink_entry(dir, name, expected) {
                return None;
            }
            bytes += expected.blocks() * 512;
        }
        (!cancelled() && sys::unlink_entry(parent, &self.run.id, &self.dir)).then_some(bytes)
    }
}

impl Store {
    pub(crate) fn expire_runs(
        &self,
        now: u64,
        cancelled: impl Fn() -> bool,
        open: impl Fn(&[RawFd]) -> Option<HashSet<RootId>>,
    ) -> (u64, usize) {
        let mut total = (0, 0);
        let Some(cutoff) = now.checked_sub(DAY_MS + 1) else {
            return total;
        };
        if cancelled() || !self.dir.is_absolute() || !self.cleanup_root() {
            return total;
        }
        let runs_dir = self.dir.join("runs");
        let Some(parent) = folder(&runs_dir) else {
            return total;
        };
        let Ok(meta) = parent.metadata() else {
            return total;
        };
        if meta.uid() != sys::own_uid()
            || plain_metadata(&self.dir).is_none_or(|dir| dir.dev() != meta.dev())
        {
            return total;
        }
        let (runs, _) = self.history(true, &cancelled);
        let busy: HashSet<_> = runs
            .iter()
            .filter(|r| !r.finished_by(now))
            .map(|r| &r.key)
            .collect();
        let sources: HashSet<_> = runs
            .iter()
            .filter(|r| !r.finished_by(cutoff))
            .filter_map(|r| r.plan.from.as_ref())
            .collect();
        let mut eligible = runs
            .iter()
            .take_while(|_| !cancelled())
            .filter(|r| {
                generated_id(&r.id)
                    && r.valid_key()
                    && r.finished_by(cutoff)
                    && !busy.contains(&r.key)
                    && !sources.contains(&r.id)
            })
            .filter_map(|run| Record::inspect(self, run, meta.dev(), cutoff));

        loop {
            let batch: Vec<_> = eligible.by_ref().take(SNAPSHOT_RUNS).collect();
            if cancelled() || batch.is_empty() {
                break;
            }
            let exempt: Vec<_> = batch
                .iter()
                .map(|record| record.lock.0.as_raw_fd())
                .collect();
            let Some(held) = open(&exempt) else { break };
            for record in batch {
                if cancelled()
                    || !plain_parents(&runs_dir)
                    || plain_metadata(&runs_dir).is_none_or(|current| {
                        current.dev() != meta.dev() || current.ino() != meta.ino()
                    })
                {
                    return total;
                }
                if let Some(dir) = record.recheck(self, &held, cutoff)
                    && let Some(bytes) = record.remove(&parent, &dir, &cancelled)
                {
                    total.0 += bytes;
                    total.1 += 1;
                }
            }
        }
        total
    }
}
