//! Private disposable trees only. A prefix in the shared temp directory,
//! an arbitrary session path, or an old checkout is never deletion authority.
#[cfg(target_os = "macos")]
mod attach;
#[cfg(target_os = "macos")]
mod killed;
#[cfg(target_os = "macos")]
pub(super) mod open;
mod plan;
#[cfg(target_os = "macos")]
mod playwright;
#[cfg(target_os = "macos")]
mod test_fixture;
pub mod worker;

use super::{
    Sweep, rules,
    saved::entry::{self, Entry, RootId},
};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

const TRANSFER_TTL: Duration = Duration::from_secs(72 * 60 * 60);
const WORKER_TTL: Duration = Duration::from_secs(2 * 60 * 60);
const WORKER_PRESSURE_TTL: Duration = Duration::from_secs(15 * 60);
const INCOMING: &str = "handoff-in";

// remote/src/remote/handoff.rs retains terminal decisions permanently. Staged
// and committing transfers can still be resumed, even after a long absence.
// Records have no completion time. Use each transfer tree's own mtimes:
// saving an unrelated transfer rewrites the entire decision file.
fn finished(profile: &Path) -> Option<BTreeMap<String, serde_json::Value>> {
    let file = Entry::at(profile, Path::new("session-handoffs-in.json"), false)
        .ok()?
        .file(false)
        .ok()?;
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

// Inbound transfers can contain a project's session. Retrying removal of
// explicitly closed scratch is independent of project policy.
fn transfers_enabled(profile: &Path) -> bool {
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

enum Origin {
    #[cfg(target_os = "macos")]
    Fixture(test_fixture::Fixture),
    Worker {
        killed: Option<SystemTime>,
        release: worker::Release,
    },
    #[cfg(target_os = "macos")]
    Playwright(playwright::Check),
    Transfer {
        profile: PathBuf,
        decision: serde_json::Value,
    },
}

pub(super) fn removal_failed(summary: &mut Sweep, kind: &str, path: &Path, error: std::io::Error) {
    summary.fail_at(
        "temp-folders",
        path,
        None,
        &crate::server::Fault::new("remove_failed", format!("{kind}: {error}")),
    );
}

fn skipped(summary: &mut Sweep, kind: &str, path: &Path, reason: &'static str) {
    let message = match reason {
        "unreadable" => "Could not read the temporary directory or its contents",
        "process_check_failed" => "Could not verify the running processes and open files",
        _ => return summary.keep(reason),
    };
    summary.fail_at(
        "temp-folders",
        path,
        None,
        &crate::server::Fault::new(reason, format!("{kind}: {message}")),
    );
}

/// The caller must hold desktop folder admission while retiring this candidate.
pub struct Candidate {
    path: PathBuf,
    parent_id: RootId,
    id: RootId,
    cutoff: SystemTime,
    origin: Origin,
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

    fn discover(
        parent: &File,
        path: &Path,
        cutoff: SystemTime,
        origin: Origin,
    ) -> Result<Self, &'static str> {
        let name = Path::new(path.file_name().ok_or("unexpected_entry")?);
        let dir = Entry::in_dir(parent.try_clone().map_err(|_| "unreadable")?, name, false)
            .and_then(|entry| entry.open_directory())
            .map_err(|_| "unexpected_entry")?;
        let parent_id = entry::identity(parent).map_err(|_| "unreadable")?;
        let id = entry::identity(&dir).map_err(|_| "unreadable")?;
        let modified = dir
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|_| "unreadable")?;
        if parent_id[..2] != id[..2] {
            return Err("different_device");
        }
        let cutoff = match origin {
            Origin::Worker {
                killed: Some(end), ..
            } => cutoff.max(end),
            _ => cutoff,
        };
        // Each Playwright shard has its own lease. A write to the shared
        // root must not extend all of them.
        #[cfg(target_os = "macos")]
        let shared = matches!(origin, Origin::Playwright(_));
        #[cfg(not(target_os = "macos"))]
        let shared = false;
        if !shared && !plan::old_directory(parent_id, id, modified, cutoff) {
            return Err("recent");
        }
        Ok(Self {
            path: path.to_owned(),
            parent_id,
            id,
            cutoff,
            origin,
        })
    }

    #[cfg(test)]
    fn retire(self) -> bool {
        self.retire_report(
            &|| true,
            #[cfg(target_os = "macos")]
            tests::test_digest,
        )
        .count
            > 0
    }

    pub fn retire_report(
        self,
        go: &dyn Fn() -> bool,
        #[cfg(target_os = "macos")] verify: fn(&[u8], &str) -> bool,
    ) -> Sweep {
        let mut report = Sweep::default();
        let kind = self.kind();
        if let Err(reason) = self.retire_checked(
            &mut report,
            go,
            #[cfg(target_os = "macos")]
            verify,
        ) {
            skipped(&mut report, kind, &self.path, reason);
        }
        report
    }

    fn kind(&self) -> &'static str {
        match self.origin {
            Origin::Worker { .. } => "worker-scratch",
            Origin::Transfer { .. } => "handoff-in",
            #[cfg(target_os = "macos")]
            Origin::Fixture(_) => "test-fixture",
            #[cfg(target_os = "macos")]
            Origin::Playwright(_) => "playwright",
        }
    }

    fn retire_checked(
        &self,
        report: &mut Sweep,
        go: &dyn Fn() -> bool,
        #[cfg(target_os = "macos")] verify: playwright::Digest,
    ) -> Result<(), &'static str> {
        let parent = self.path.parent().ok_or("changed")?;
        let name = Path::new(self.path.file_name().ok_or("changed")?);
        let dir = entry::directory(parent).map_err(|_| "changed")?;
        if entry::identity(&dir).ok() != Some(self.parent_id) {
            return Err("changed");
        }
        let layout = match self.origin {
            Origin::Worker { ref release, .. } => plan::Layout::Slot(release.marker()),
            #[cfg(target_os = "macos")]
            Origin::Fixture(ref fixture) => plan::Layout::Fixture(fixture.root),
            #[cfg(target_os = "macos")]
            Origin::Playwright(check) => {
                return playwright::retire(self, &dir, check, verify, report, go);
            }
            Origin::Transfer { .. } => plan::Layout::Transfer,
        };
        let mut inspection = plan::Inspection::default();
        let mut tree = inspection.inspect(&dir, &self.path, self.cutoff, layout)?;
        if tree.id != self.id {
            return Err("changed");
        }
        #[cfg(target_os = "macos")]
        if tree.in_use(&open::files(&inspection.lock_fds)?) {
            return Err("process_open_file");
        }
        match &self.origin {
            #[cfg(target_os = "macos")]
            Origin::Fixture(fixture) => {
                fixture.abandoned(&self.path)?;
                test_fixture::private(&dir)?;
            }
            Origin::Transfer { profile, decision } => {
                if !transfers_enabled(profile)
                    || finished(profile)
                        .as_ref()
                        .and_then(|rows| rows.get(name.to_str()?))
                        != Some(decision)
                {
                    return Err("transfer_policy");
                }
            }
            Origin::Worker { killed, .. } => {
                if !worker::private_root(parent) || !worker::inactive(&self.path) {
                    return Err("worker_active");
                }
                #[cfg(target_os = "macos")]
                if killed.is_some() && worker::owner(&self.path).is_none_or(crate::sys::alive) {
                    return Err("worker_active");
                }
                #[cfg(not(target_os = "macos"))]
                let _ = killed;
            }
            #[cfg(target_os = "macos")]
            Origin::Playwright(_) => unreachable!(),
        }
        #[cfg(unix)]
        if super::facts::processes_in(&[&self.path]) {
            return Err("process_active_or_unknown");
        }
        if let Origin::Worker { release, .. } = &self.origin
            && (!release.current(&self.path) || !tree.valid_receipt(&dir, release))
        {
            return Err("worker_active");
        }
        if !go() {
            return Err("state_changed");
        }
        #[cfg(target_os = "macos")]
        if !inspection.fixture.unchanged() {
            return Err("changed");
        }
        // A hold takes precedence over a failed removal preflight.
        #[cfg(target_os = "macos")]
        if let Some(error) = inspection.worker_write_error {
            removal_failed(report, self.kind(), &self.path, error);
            return Ok(());
        }
        if matches!(self.origin, Origin::Worker { .. }) && worker::keep(&self.path) {
            return Err("worker_keep");
        }
        match tree.remove(&dir) {
            Ok(()) => {
                if matches!(self.origin, Origin::Worker { .. }) {
                    worker::removed(&self.path, "disk-care-retry");
                }
                report.add(inspection.bytes, 1);
            }
            Err(error) => removal_failed(report, self.kind(), &self.path, error),
        }
        Ok(())
    }
}

pub fn scan_candidates(
    profile: &Path,
    pressure: bool,
    deleted: &worker::Deletions,
) -> (Vec<Candidate>, Sweep) {
    plan::expire_retries();
    scan_with_deletions(
        profile,
        &std::env::temp_dir(),
        SystemTime::now(),
        pressure,
        deleted,
        #[cfg(target_os = "macos")]
        playwright::idle,
        #[cfg(target_os = "macos")]
        private_temp,
    )
}

#[cfg(any(test, feature = "test-support"))]
pub fn scan(profile: &Path, temp: &Path, now: SystemTime, pressure: bool) -> Vec<Candidate> {
    scan_in(
        profile,
        temp,
        now,
        pressure,
        #[cfg(target_os = "macos")]
        |_| Ok(()),
        #[cfg(target_os = "macos")]
        |_| true,
    )
    .0
}

#[derive(Default)]
struct Scan {
    found: Vec<Candidate>,
    summary: Sweep,
}

impl Scan {
    fn add(&mut self, kind: &str, path: &Path, item: Result<Candidate, &'static str>) {
        match item {
            Ok(candidate) => self.found.push(candidate),
            Err(reason) => skipped(&mut self.summary, kind, path, reason),
        }
    }

    fn under(
        &mut self,
        root: &Path,
        kind: &str,
        cutoff: SystemTime,
        classify: impl Fn(&Path) -> Result<Origin, &'static str>,
    ) {
        let Ok(parent) = entry::directory(root) else {
            skipped(&mut self.summary, kind, root, "unreadable");
            return;
        };
        let Some(names) = plan::children(&parent) else {
            skipped(&mut self.summary, kind, root, "unreadable");
            return;
        };
        for name in names {
            let path = root.join(name);
            self.add(
                kind,
                &path,
                classify(&path)
                    .and_then(|origin| Candidate::discover(&parent, &path, cutoff, origin)),
            );
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub(super) fn scan_in(
    profile: &Path,
    temp: &Path,
    now: SystemTime,
    pressure: bool,
    #[cfg(target_os = "macos")] check: playwright::Check,
    #[cfg(target_os = "macos")] trusted: fn(&Path) -> bool,
) -> (Vec<Candidate>, Sweep) {
    scan_with_deletions(
        profile,
        temp,
        now,
        pressure,
        &worker::Deletions::default(),
        #[cfg(target_os = "macos")]
        check,
        #[cfg(target_os = "macos")]
        trusted,
    )
}

fn scan_with_deletions(
    profile: &Path,
    temp: &Path,
    now: SystemTime,
    pressure: bool,
    deleted: &worker::Deletions,
    #[cfg(target_os = "macos")] check: playwright::Check,
    #[cfg(target_os = "macos")] trusted: fn(&Path) -> bool,
) -> (Vec<Candidate>, Sweep) {
    let mut scan = Scan::default();
    let ttl = if pressure {
        WORKER_PRESSURE_TTL
    } else {
        WORKER_TTL
    };
    if let Ok(temp) = fs::canonicalize(temp)
        && let Some(cutoff) = now.checked_sub(ttl)
    {
        let root = temp.join(worker::ROOT);
        if worker::private_root(&root) {
            #[cfg(target_os = "macos")]
            let evidence = std::cell::OnceCell::new();
            scan.under(&root, "worker-scratch", cutoff, |path| {
                let pid = worker::owner(path).ok_or("invalid_worker")?;
                let release = worker::abandoned(path, deleted).ok_or("worker_active")?;
                #[cfg(target_os = "macos")]
                let killed = if pressure {
                    None
                } else {
                    evidence
                        .get_or_init(|| killed::Killed::read(profile).unwrap_or_default())
                        .cutoff(path, pid, now)
                        .filter(|end| *end > cutoff)
                };
                #[cfg(not(target_os = "macos"))]
                let killed = {
                    let _ = pid;
                    None
                };
                Ok(Origin::Worker { killed, release })
            });
        } else if root.symlink_metadata().is_ok() {
            scan.summary.keep("untrusted_worker_root");
        }
        #[cfg(target_os = "macos")]
        playwright::discover(&temp, now, pressure, check, &mut scan);
        #[cfg(target_os = "macos")]
        if trusted(&temp)
            && let Some(cutoff) = now.checked_sub(WORKER_TTL)
        {
            test_fixture::discover(profile, &temp, cutoff, &mut scan);
        }
    } else {
        skipped(&mut scan.summary, "temp-root", temp, "unreadable");
    }
    if let Some(cutoff) = now.checked_sub(TRANSFER_TTL)
        && let Ok(profile) = fs::canonicalize(profile)
        && let Ok(meta) = profile.join(INCOMING).symlink_metadata()
    {
        if meta.is_dir()
            && !crate::fs::disk::linked(&meta)
            && transfers_enabled(&profile)
            && let Some(rows) = finished(&profile)
        {
            scan.under(&profile.join(INCOMING), INCOMING, cutoff, |path| {
                let id = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .ok_or("transfer_unknown")?;
                if !terminal(&rows, id) {
                    return Err("transfer_not_finished");
                }
                Ok(Origin::Transfer {
                    profile: profile.clone(),
                    decision: rows[id].clone(),
                })
            });
        } else {
            scan.summary.keep("transfer_policy");
        }
    }
    (scan.found, scan.summary)
}

#[cfg(target_os = "macos")]
fn private_temp(temp: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    temp.file_name().is_some_and(|name| name == "T")
        && temp.ancestors().nth(3) == Some(Path::new("/private/var/folders"))
        && temp
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.uid() == crate::sys::own_uid() && m.mode() & 0o022 == 0)
}

#[cfg(test)]
pub(super) mod tests;
