//! A bounded, process-local record of real tool executions. No environment,
//! output, prompt or session handle is copied into the check runner's store.
//! Such an observation cannot skip a test, affect admission or authorize a
//! command. Only the live host creates one, never a transcript or a report.
use super::{Receipt, Receipts, Run, State};
use crate::inputs::{same_inputs, session_digest, sha256_hex};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::SystemTime,
};

pub(super) const PREFIX: &str = "shell-";
const MAX_RUNS: usize = 1024;
static RUNS: Mutex<VecDeque<Arc<SessionCheck>>> = Mutex::new(VecDeque::new());

#[derive(Clone)]
pub enum SessionCommand {
    Shell(String),
    /// The inner argv of a foreground `momo check`. Only the runner
    /// issues its receipt, even if the shell also reported success.
    Wrapped(String),
}

pub struct SessionCheck {
    id: String,
    tag: String,
    owner: String,
    named: OnceLock<String>,
    root: PathBuf,
    cwd: PathBuf,
    command: Option<SessionCommand>,
    wrapped_id: OnceLock<String>,
    invocation: String,
    edited: Option<String>,
    started: SystemTime,
    ended: OnceLock<u64>,
    input: OnceLock<Option<String>>,
    passed: OnceLock<Option<bool>>,
    recovered: OnceLock<Arc<SessionCheck>>,
}

impl SessionCheck {
    /// The owner is a digest of the host's process tag, folder, generation
    /// and grant. Replacing the exact invocation immediately invalidates a
    /// previous pass, including when the replacement never finishes.
    pub fn start(
        tag: &str,
        owner: &str,
        root: PathBuf,
        cwd: PathBuf,
        invocation: String,
        command: Option<SessionCommand>,
        edited: Option<String>,
    ) -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let started = SystemTime::now();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let key = sha256_hex(format!("{owner}\0{started:?}\0{sequence}").as_bytes());
        let run = Arc::new(Self {
            id: format!("{PREFIX}{}_{}_{}", &key[..8], &key[8..16], &key[16..24]),
            tag: sha256_hex(tag.as_bytes()),
            owner: owner.to_owned(),
            named: OnceLock::new(),
            root,
            cwd,
            command,
            wrapped_id: OnceLock::new(),
            invocation,
            edited,
            started,
            ended: OnceLock::new(),
            input: OnceLock::new(),
            passed: OnceLock::new(),
            recovered: OnceLock::new(),
        });
        let mut rows = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        rows.retain(|old| !old.belongs_to(owner) || old.invocation != run.invocation);
        if rows.len() >= MAX_RUNS {
            rows.pop_front();
        }
        rows.push_back(run.clone());
        run
    }

    fn belongs_to(&self, owner: &str) -> bool {
        self.owner == owner || self.named.get().is_some_and(|named| named == owner)
    }

    /// One native pending-to-real handoff. Never transfer a named session
    /// to a second identity or look up a run by a command alone.
    pub fn promote(pending: &str, named: &str) {
        let rows = RUNS.lock().unwrap_or_else(|e| e.into_inner());
        for row in rows.iter().filter(|row| row.owner == pending) {
            let _ = row.named.set(named.to_owned());
        }
    }

    /// Called on a blocking worker. A report arriving before the capture
    /// finishes joins the same observation, without holding the registry.
    pub fn capture(&self) -> Option<&str> {
        self.input.get_or_init(|| self.digest()).as_deref()
    }

    fn digest(&self) -> Option<String> {
        session_digest(&self.root, &self.cwd, self.edited.as_deref(), self.started)
    }

    pub fn finish(&self, passed: Option<bool>) {
        let _ = self.ended.set(super::now_ms());
        let _ = self.passed.set(passed);
    }

    /// The lane witnessed a successful edit between these two executions.
    /// Retain the failed attempt solely for matching an all-attempts report.
    pub fn after_edit(&self, previous: &Arc<Self>) {
        if previous.belongs_to(&self.owner)
            && previous.tag == self.tag
            && previous.invocation == self.invocation
            && previous.cwd == self.cwd
            && previous.started <= self.started
            && previous.passed.get() == Some(&Some(false))
            && self.passed.get() == Some(&Some(true))
        {
            let _ = self.recovered.set(previous.clone());
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn started_ms(&self) -> Option<u64> {
        u64::try_from(
            self.started
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?
                .as_millis(),
        )
        .ok()
    }

    /// Use a single execution id for a wrapper observed both by the
    /// tool stream and the worker ledger. Reject an ambiguous pairing.
    fn wrapper_run<'a>(&self, receipts: &'a Receipts) -> Option<&'a Run> {
        let SessionCommand::Wrapped(inner) = self.command.as_ref()? else {
            return None;
        };
        let start = self.started_ms()?;
        let end = *self.ended.get()?;
        let cwd = self.cwd.canonicalize().ok()?;
        let mut matches = receipts.0.iter().filter(|r| {
            r.started >= start
                && r.ended.is_some_and(|t| t <= end)
                && r.state == State::Passed
                && r.session
                    .as_ref()
                    .is_some_and(|tag| sha256_hex(tag.as_bytes()) == self.tag)
                && r.argv.join(" ") == *inner
                && std::fs::canonicalize(&r.cwd).is_ok_and(|path| path == cwd)
        });
        let run = matches.next()?;
        (matches.next().is_none() && self.wrapped_id.get_or_init(|| run.id.clone()) == &run.id)
            .then_some(run)
    }

    pub fn verified_id(owner: &str, id: &str) -> Option<String> {
        let run = RUNS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|r| r.belongs_to(owner) && r.id == id)
            .cloned()?;
        if run.passed.get() != Some(&Some(true)) || !run.current(run.capture()) {
            return None;
        }
        if matches!(run.command, Some(SessionCommand::Wrapped(_))) {
            let receipts = Receipts::read();
            let cli = run.wrapper_run(&receipts)?;
            return receipts
                .files_match(&cli.id, cli.inputs.as_deref())
                .then(|| cli.id.clone());
        }
        Some(run.id.clone())
    }

    #[cfg(test)]
    pub(crate) fn verified(owner: &str, id: &str) -> bool {
        Self::verified_id(owner, id).is_some()
    }

    /// Only the already verified report's run can supply its source scope.
    pub fn edited_file(id: &str) -> Option<String> {
        RUNS.lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|r| {
                (r.id == id || r.wrapped_id.get().is_some_and(|wrapped| wrapped == id))
                    && r.passed.get() == Some(&Some(true))
            })?
            .edited
            .clone()
    }

    pub fn invalidate(owner: &str) {
        RUNS.lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|run| !run.belongs_to(owner));
    }

    fn current(&self, digest: Option<&str>) -> bool {
        let Some(expected) = self.capture() else {
            return false;
        };
        if !same_inputs(Some(expected), digest) || self.digest().as_deref() != Some(expected) {
            return false;
        }
        RUNS.lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|r| r.id == self.id)
    }
}

pub(super) fn matches(id: &str, digest: Option<&str>) -> bool {
    let row = RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|r| r.id == id)
        .cloned();
    row.is_some_and(|r| r.passed.get().is_some_and(Option::is_some) && r.current(digest))
}

pub(super) fn recovered_failure(id: &str, passes: &[String]) -> bool {
    RUNS.lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|run| passes.contains(&run.id) && run.recovered.get().is_some_and(|old| old.id == id))
}

pub(super) fn receipts(tag: &str, owner: &str, receipts: &Receipts) -> Vec<(u64, Receipt)> {
    let tag = sha256_hex(tag.as_bytes());
    let runs = RUNS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|r| r.belongs_to(owner) && r.tag == tag)
        .cloned()
        .collect::<Vec<_>>();
    runs.iter()
        .flat_map(|run| run.recovered.get().into_iter().chain([run]))
        .filter_map(|run| {
            let SessionCommand::Shell(command) = run.command.as_ref()? else {
                run.wrapper_run(receipts);
                return None;
            };
            let passed = run.passed.get().copied().flatten();
            let fingerprint = passed.and_then(|_| run.capture().map(str::to_owned));
            Some((
                run.started_ms()?,
                Receipt {
                    id: run.id.clone(),
                    command: command.clone(),
                    passed,
                    stale: fingerprint.is_none(),
                    fingerprint,
                },
            ))
        })
        .collect()
}
