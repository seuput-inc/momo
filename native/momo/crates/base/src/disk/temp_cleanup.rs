//! Private disposable trees only. A prefix in the shared temp directory,
//! an arbitrary session path, or an old checkout is never deletion authority.
mod plan;
pub mod worker;

use super::{
    rules,
    saved::entry::{self, Entry, RootId},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const TTL: Duration = Duration::from_secs(72 * 60 * 60);
const INCOMING: &str = "handoff-in";

// remote/src/remote/handoff.rs retains terminal decisions permanently. Staged
// and committing transfers can still be resumed, even after a long absence.
fn finished(profile: &Path, cutoff: SystemTime) -> Option<BTreeMap<String, serde_json::Value>> {
    let file = Entry::at(profile, Path::new("session-handoffs-in.json"), false)
        .ok()?
        .file(false)
        .ok()?;
    if file.metadata().ok()?.modified().ok()? > cutoff {
        return None;
    }
    serde_json::from_reader(file).ok()
}

fn terminal(rows: &BTreeMap<String, serde_json::Value>, id: &str) -> bool {
    if !(8..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return false;
    }
    let Some(row) = rows.get(id) else {
        return false;
    };
    let state = &row["state"];
    row["from"].as_str().is_some_and(|s| !s.is_empty())
        && match state["kind"].as_str() {
            Some("done") => state["path"].as_str().is_some_and(|p| !p.is_empty()),
            Some("aborted") => true,
            _ => false,
        }
}

// Neither a crash-left scratch slot nor an inbound transfer records a
// trustworthy project. With an opt-out we cannot exclude that project.
fn enabled(profile: &Path) -> bool {
    let path = Path::new("disk-care/cleanup.json");
    let Ok(entry) = Entry::at(profile, path, false) else {
        return false;
    };
    let mut bytes = Vec::new();
    if entry
        .file(false)
        .and_then(|mut file| file.read_to_end(&mut bytes))
        .is_err()
    {
        return false;
    }
    rules::parse_state(path, &bytes, crate::clock::now_ms()).is_ok_and(|state| {
        state.rules.orchestration_workers.enabled
            && state.projects.keys().all(|repo| {
                let policy = state.resolve(Some(repo));
                !policy.project_off && policy.rules.orchestration_workers.enabled
            })
    })
}

/// The caller must hold desktop folder admission while retiring this candidate.
pub struct Candidate {
    profile: PathBuf,
    path: PathBuf,
    parent_id: RootId,
    id: RootId,
    cutoff: SystemTime,
}

impl Candidate {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn held_by(&self, folders: &[String]) -> bool {
        self.path
            .to_str()
            .is_none_or(|path| folders.iter().any(|cwd| super::cleanup_holds(path, cwd)))
    }

    fn discover(profile: &Path, parent: &File, path: PathBuf, cutoff: SystemTime) -> Option<Self> {
        let name = Path::new(path.file_name()?);
        let dir = Entry::in_dir(parent.try_clone().ok()?, name, false)
            .ok()?
            .open_directory()
            .ok()?;
        if dir.metadata().ok()?.modified().ok()? > cutoff {
            return None;
        }
        let parent_id = entry::identity(parent).ok()?;
        let id = entry::identity(&dir).ok()?;
        if parent_id[..2] != id[..2] {
            return None;
        }
        Some(Self {
            profile: profile.into(),
            path,
            parent_id,
            id,
            cutoff,
        })
    }

    pub fn retire(self) -> bool {
        self.checked_remove().is_some()
    }

    fn checked_remove(&self) -> Option<()> {
        let parent = self.path.parent()?;
        let name = Path::new(self.path.file_name()?);
        let dir = entry::directory(parent).ok()?;
        if entry::identity(&dir).ok()? != self.parent_id {
            return None;
        }
        let worker = parent.file_name().is_some_and(|base| base == worker::ROOT);
        let layout = if worker {
            plan::Layout::Slot
        } else {
            plan::Layout::Transfer
        };
        let tree = plan::Plan::inspect(&dir, name, self.cutoff, 0, layout)?;
        if tree.id != self.id || !enabled(&self.profile) {
            return None;
        }
        if worker {
            if !worker::private_root(parent) || !worker::abandoned(&self.path) {
                return None;
            }
        } else if !terminal(&finished(&self.profile, self.cutoff)?, name.to_str()?) {
            return None;
        }
        tree.remove(&dir)
    }
}

pub fn candidates(profile: &Path) -> Vec<Candidate> {
    scan(profile, &std::env::temp_dir(), SystemTime::now())
}

fn scan(profile: &Path, temp: &Path, now: SystemTime) -> Vec<Candidate> {
    let mut found = Vec::new();
    let Some(cutoff) = now.checked_sub(TTL) else {
        return found;
    };
    if !enabled(profile) {
        return found;
    }
    let Ok(profile) = fs::canonicalize(profile) else {
        return found;
    };
    if let Ok(temp) = fs::canonicalize(temp) {
        let root = temp.join(worker::ROOT);
        if worker::private_root(&root)
            && let Ok(parent) = entry::directory(&root)
            && let Ok(entries) = fs::read_dir(&root)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if worker::abandoned(&path)
                    && let Some(item) = Candidate::discover(&profile, &parent, path, cutoff)
                {
                    found.push(item);
                }
            }
        }
    }
    let incoming = profile.join(INCOMING);
    if let Ok(parent) = entry::directory(&incoming)
        && let Some(rows) = finished(&profile, cutoff)
        && let Ok(entries) = fs::read_dir(&incoming)
    {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|id| terminal(&rows, id))
                && let Some(item) = Candidate::discover(&profile, &parent, entry.path(), cutoff)
            {
                found.push(item);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests;
