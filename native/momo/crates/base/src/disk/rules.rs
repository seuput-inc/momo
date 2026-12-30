//! Automatic workspace cleanup: the rules and what they decide (Orca's policy, evaluator and run history,
//! `src/shared/workspace-cleanup/workspace-cleanup-{policy,evaluation,run}.ts` and
//! `src/main/workspaces/cleanup/workspace-cleanup-run-history.ts` at d75eb51c, MIT; adapted).
//!
//! The rules (Orca's definitions): **merged** (its work is in the base), **unchanged** (no commit of its own, once
//! `afterDays` passed since its last activity), **inactive** (no activity for `afterDays`), **finished automation run**
//! (a routine's run made it and ended) and **released orchestration worker** (an agent child that made it was closed
//! and its work landed). Each project uses the global rules, none (`off`) or its own (`custom`). A match still waits
//! out `GRACE_MS` since the last activity and every protection; a pinned workspace, the main checkout and a folder
//! that is no repository are never touched. The decision is always delete or keep: nothing is saved or archived on the
//! way (the owner's rule, 1 Dec 2026); the removal itself is `removal.rs`, never forced.
//!
//! Momo's owner added two points for the upgrade: the first run after it only previews (removes nothing) until the
//! person has seen what it would remove, and every workspace's last activity counts from no earlier than the upgrade.
//!
//! State lives in one file (`<userData>/disk-care/cleanup.json`): the rules, the projects' overrides, the upgrade
//! time, the preview gate, the newest `RUN_LIMIT` runs and every deletion (`removals.rs`).

use crate::handle;
use crate::relock::Relock;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cleanup::{self, Blocker, Candidate, Context, Reason, Target};
use super::tree::write_atomic;
use crate::git::read::blocking;
use crate::git::run::Git;
use crate::run::Runner;
use crate::server::{Fault, Registry, Reply, Scope};

mod desktop;
mod execution;
mod removals;
pub(super) use desktop::{DesktopCleanup, start_desktop};
pub use desktop::{Local, bind_desktop, local};
pub use removals::{Removal, record_removal};

/// Orca's `WORKSPACE_CLEANUP_RULE_GRACE_MS`: a workspace used within this long stays.
pub const GRACE_MS: f64 = 60.0 * 60.0 * 1000.0;
const DAY_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const MIN_DAYS: u32 = 1;
const MAX_DAYS: u32 = 3650;
/// Orca's `WORKSPACE_CLEANUP_REPORT_RUN_LIMIT` and `_ROW_LIMIT`.
pub const RUN_LIMIT: usize = 20;
pub const ROW_LIMIT: usize = 200;
const STATE_VERSION: u32 = 1;

/// Orca's `keepWhen`: `uncommitted` keeps uncommitted and unpushed work; `any-local-files` also keeps ignored files
/// such as `.env` (Orca's default, and Momo's).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum KeepWhen {
    Uncommitted,
    #[default]
    AnyLocalFiles,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Switch {
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Timed {
    pub enabled: bool,
    pub after_days: u32,
}

/// Orca's `WorkspaceCleanupRules` without the inactive rule's archive action: Momo never archives as part of a
/// cleanup, so the inactive rule deletes (Orca picks delete too while it cannot archive).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Rules {
    pub merged: Switch,
    pub unchanged: Timed,
    pub inactive: Timed,
    pub automation_runs: Switch,
    pub orchestration_workers: Switch,
    pub keep_when: KeepWhen,
}

impl Default for Rules {
    /// The owner's defaults (O1, 1 Dec 2026): every rule on but inactive; Orca's thresholds and `keepWhen`.
    fn default() -> Self {
        Rules {
            merged: Switch { enabled: true },
            unchanged: Timed {
                enabled: true,
                after_days: 1,
            },
            inactive: Timed {
                enabled: false,
                after_days: 30,
            },
            automation_runs: Switch { enabled: true },
            orchestration_workers: Switch { enabled: true },
            keep_when: KeepWhen::AnyLocalFiles,
        }
    }
}

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn enabled(rule: &Value, fallback: bool) -> bool {
    field(rule, "enabled").as_bool().unwrap_or(fallback)
}

fn days(rule: &Value, fallback: u32) -> u32 {
    match field(rule, "afterDays").as_f64() {
        Some(days) if days.is_finite() => {
            // Clamped and rounded as Orca's `normalizeDays`.
            let clamped = days.round().clamp(f64::from(MIN_DAYS), f64::from(MAX_DAYS));
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let whole = clamped as u32;
            whole
        }
        _ => fallback,
    }
}

impl Rules {
    /// Orca's `normalizeWorkspaceCleanupRules`: each field repaired on its own; a missing or invalid one takes its
    /// default.
    pub fn normalize(value: &Value) -> Rules {
        let base = Rules::default();
        let unchanged = field(value, "unchanged");
        let inactive = field(value, "inactive");
        Rules {
            merged: Switch {
                enabled: enabled(field(value, "merged"), base.merged.enabled),
            },
            unchanged: Timed {
                enabled: enabled(unchanged, base.unchanged.enabled),
                after_days: days(unchanged, base.unchanged.after_days),
            },
            inactive: Timed {
                enabled: enabled(inactive, base.inactive.enabled),
                after_days: days(inactive, base.inactive.after_days),
            },
            automation_runs: Switch {
                enabled: enabled(field(value, "automationRuns"), base.automation_runs.enabled),
            },
            orchestration_workers: Switch {
                enabled: enabled(
                    field(value, "orchestrationWorkers"),
                    base.orchestration_workers.enabled,
                ),
            },
            keep_when: serde_json::from_value(field(value, "keepWhen").clone())
                .unwrap_or(base.keep_when),
        }
    }

    pub fn any_on(&self) -> bool {
        self.merged.enabled
            || self.unchanged.enabled
            || self.inactive.enabled
            || self.automation_runs.enabled
            || self.orchestration_workers.enabled
    }
}

/// A project's override (Orca's `RepoWorkspaceCleanupPolicy`); absent: the global rules.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "kebab-case")]
pub enum ProjectPolicy {
    Off,
    Custom { rules: Rules },
}

/// The rules one workspace runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub project_off: bool,
    pub rules: Rules,
}

/// Why a workspace goes (Orca's `WorkspaceCleanupRuleReason`).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum RuleReason {
    Merged,
    Unchanged,
    Inactive,
    AutomationRun,
    OrchestrationWorker,
}

/// Why it stays (Orca's `WorkspaceCleanupKeepCause`, without the archive causes, plus Momo's four protections).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum KeepCause {
    NotRemovable,
    ProjectOff,
    RulesOff,
    Pinned,
    NoRuleMatched,
    Waiting,
    RecentlyActive,
    ActiveWorkspace,
    AgentRunning,
    TerminalRunning,
    TerminalUnknown,
    UnsavedEditorChanges,
    UncommittedChanges,
    UnpushedCommits,
    IgnoredFiles,
    GitUnknown,
    OpenTab,
    ProcessInside,
    OperationInProgress,
    Locked,
    ProcessUnknown,
    SessionsUnknown,
    Submodules,
    ArchiveHook,
    SavedRef,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub elapsed_days: u32,
    pub after_days: u32,
}

/// What the runner does with one workspace now (Orca's `WorkspaceCleanupEvaluation`; Momo has no archive action).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "kebab-case")]
pub enum Verdict {
    Delete {
        reason: RuleReason,
    },
    #[serde(rename_all = "camelCase")]
    Keep {
        cause: KeepCause,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<RuleReason>,
        #[serde(skip_serializing_if = "Option::is_none")]
        waiting: Option<Waiting>,
    },
}

fn keep(cause: KeepCause) -> Verdict {
    Verdict::Keep {
        cause,
        reason: None,
        waiting: None,
    }
}

/// Orca's `PROTECTIONS` in its order, then Momo's four. `ssh-disconnected` is Momo's `host-disconnected`.
const PROTECTIONS: [(Blocker, KeepCause); 21] = [
    // Used within the hour anywhere inside the folder (a session whose cwd is below it): Orca's grace, read wide.
    (Blocker::RecentVisibleContext, KeepCause::RecentlyActive),
    (Blocker::ActiveWorkspace, KeepCause::ActiveWorkspace),
    (Blocker::LiveAgent, KeepCause::AgentRunning),
    (Blocker::RunningTerminal, KeepCause::TerminalRunning),
    (Blocker::TerminalLivenessUnknown, KeepCause::TerminalUnknown),
    (Blocker::DirtyEditorBuffer, KeepCause::UnsavedEditorChanges),
    (Blocker::DirtyFiles, KeepCause::UncommittedChanges),
    (Blocker::UnpushedCommits, KeepCause::UnpushedCommits),
    (Blocker::IgnoredFiles, KeepCause::IgnoredFiles),
    (Blocker::UnknownBase, KeepCause::GitUnknown),
    (Blocker::GitStatusError, KeepCause::GitUnknown),
    (Blocker::HostDisconnected, KeepCause::GitUnknown),
    (Blocker::OpenTab, KeepCause::OpenTab),
    (Blocker::ProcessInside, KeepCause::ProcessInside),
    (Blocker::OperationInProgress, KeepCause::OperationInProgress),
    (Blocker::Locked, KeepCause::Locked),
    (Blocker::ProcessUnknown, KeepCause::ProcessUnknown),
    (Blocker::SessionsUnknown, KeepCause::SessionsUnknown),
    (Blocker::Submodules, KeepCause::Submodules),
    (Blocker::ArchiveHook, KeepCause::ArchiveHook),
    (Blocker::SavedRef, KeepCause::SavedRef),
];

/// One workspace as the rules see it.
pub struct Input<'a> {
    pub reasons: &'a [RuleReason],
    pub blockers: &'a [Blocker],
    /// Epoch ms; already floored at the upgrade time.
    pub last_activity: f64,
}

enum Match {
    Reason(RuleReason),
    Waiting(Waiting),
}

fn timed(reason: RuleReason, after_days: u32, elapsed: f64) -> Match {
    if elapsed >= f64::from(after_days) * DAY_MS {
        Match::Reason(reason)
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let elapsed_days = (elapsed.max(0.0) / DAY_MS).floor() as u32;
        Match::Waiting(Waiting {
            elapsed_days,
            after_days,
        })
    }
}

/// Orca's `evaluateWorkspaceCleanup`, in its order.
pub fn evaluate(input: &Input, policy: &Resolved, now: f64) -> Verdict {
    if input.blockers.iter().any(|blocker| {
        matches!(
            blocker,
            Blocker::MainWorktree | Blocker::FolderRepo | Blocker::Dismissed
        )
    }) {
        return keep(KeepCause::NotRemovable);
    }
    if policy.project_off {
        return keep(KeepCause::ProjectOff);
    }
    let rules = &policy.rules;
    if !rules.any_on() {
        return keep(KeepCause::RulesOff);
    }
    if input.blockers.contains(&Blocker::Pinned) {
        return keep(KeepCause::Pinned);
    }
    let elapsed = now - input.last_activity;
    let has = |reason| input.reasons.contains(&reason);
    let mut matches = Vec::new();
    if rules.merged.enabled && has(RuleReason::Merged) {
        matches.push(Match::Reason(RuleReason::Merged));
    }
    if rules.automation_runs.enabled && has(RuleReason::AutomationRun) {
        matches.push(Match::Reason(RuleReason::AutomationRun));
    }
    if rules.orchestration_workers.enabled && has(RuleReason::OrchestrationWorker) {
        matches.push(Match::Reason(RuleReason::OrchestrationWorker));
    }
    if rules.unchanged.enabled && has(RuleReason::Unchanged) {
        matches.push(timed(
            RuleReason::Unchanged,
            rules.unchanged.after_days,
            elapsed,
        ));
    }
    if rules.inactive.enabled {
        matches.push(timed(
            RuleReason::Inactive,
            rules.inactive.after_days,
            elapsed,
        ));
    }
    let Some(reason) = matches.iter().find_map(|found| match found {
        Match::Reason(reason) => Some(*reason),
        Match::Waiting(_) => None,
    }) else {
        let closest = matches
            .iter()
            .filter_map(|found| match found {
                Match::Waiting(waiting) => Some(*waiting),
                Match::Reason(_) => None,
            })
            .min_by_key(|waiting| waiting.after_days.saturating_sub(waiting.elapsed_days));
        return match closest {
            Some(waiting) => Verdict::Keep {
                cause: KeepCause::Waiting,
                reason: None,
                waiting: Some(waiting),
            },
            None => keep(KeepCause::NoRuleMatched),
        };
    };
    if elapsed < GRACE_MS {
        return Verdict::Keep {
            cause: KeepCause::RecentlyActive,
            reason: Some(reason),
            waiting: None,
        };
    }
    for (blocker, cause) in PROTECTIONS {
        if blocker == Blocker::IgnoredFiles && rules.keep_when != KeepWhen::AnyLocalFiles {
            continue;
        }
        if input.blockers.contains(&blocker) {
            return Verdict::Keep {
                cause,
                reason: Some(reason),
                waiting: None,
            };
        }
    }
    Verdict::Delete { reason }
}

/// The rule reasons of a scanned workspace: git's (merged, unchanged) and main's (which routine run or closed agent
/// child made it). A released worker counts once its work landed: its HEAD is in the base, with or without commits.
pub fn reasons(
    candidate: &Candidate,
    automation_run: bool,
    released_worker: bool,
) -> Vec<RuleReason> {
    let mut found = Vec::new();
    let merged = candidate.reasons.contains(&Reason::Merged);
    if merged {
        found.push(RuleReason::Merged);
    }
    if candidate.reasons.contains(&Reason::Unchanged) {
        found.push(RuleReason::Unchanged);
    }
    if automation_run {
        found.push(RuleReason::AutomationRun);
    }
    if released_worker && !candidate.reasons.is_empty() {
        found.push(RuleReason::OrchestrationWorker);
    }
    found
}

// ---------------------------------------------------------------------------------------------------------------
// State: rules, overrides, the upgrade floor, the preview gate and the run history.

/// One workspace in a run (Orca's `WorkspaceCleanupRunRow`, the fields Momo has).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RunRow {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// `removed`, `kept`, `failed`, or `would-remove` in a preview.
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RuleReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_cause: Option<KeepCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_on_recheck: Option<bool>,
    /// The unmerged branch git kept after the folder went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_kept: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    /// `startup`, `hourly`, `settings`, `run-now`.
    pub trigger: String,
    pub started_at: u64,
    pub finished_at: u64,
    /// Removed nothing on purpose: the first run after the upgrade.
    #[serde(default)]
    pub preview: bool,
    pub counts: BTreeMap<String, u32>,
    pub freed_bytes: u64,
    pub rows: Vec<RunRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub version: u32,
    /// When this Momo first ran with the rules: no workspace's last activity counts from earlier.
    pub upgrade_at: u64,
    /// The preview run the person was shown; removal waits until it is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_seen: Option<String>,
    pub rules: Rules,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectPolicy>,
    /// Newest first, at most `RUN_LIMIT`.
    #[serde(default)]
    pub runs: Vec<Run>,
    /// Every folder and branch a cleanup deleted (`Removal`), oldest first, none ever dropped. Kept as written: a row
    /// this Momo does not know must not make the switches unreadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removals: Vec<Value>,
}

impl State {
    fn fresh(now: u64) -> State {
        State {
            version: STATE_VERSION,
            upgrade_at: now,
            preview_seen: None,
            rules: Rules::default(),
            projects: BTreeMap::new(),
            runs: Vec::new(),
            removals: Vec::new(),
        }
    }

    /// The rules for a workspace of the repository at `repo`.
    pub fn resolve(&self, repo: Option<&str>) -> Resolved {
        // What the screen says is what runs: with every global rule off, Automatic cleanup is Off, and a project's own
        // rules do not run either.
        if !self.rules.any_on() {
            return Resolved {
                project_off: false,
                rules: self.rules,
            };
        }
        match repo.and_then(|repo| self.projects.get(repo)) {
            Some(ProjectPolicy::Off) => Resolved {
                project_off: true,
                rules: self.rules,
            },
            Some(ProjectPolicy::Custom { rules }) => Resolved {
                project_off: false,
                rules: *rules,
            },
            None => Resolved {
                project_off: false,
                rules: self.rules,
            },
        }
    }

    /// Removal is allowed: the person saw the first run's preview.
    pub fn may_remove(&self) -> bool {
        self.preview_seen
            .as_deref()
            .is_some_and(|seen| !seen.trim().is_empty())
            && self.runs.iter().any(|run| self.is_seen_preview(run))
    }

    /// The person saw the preview run `run`: removal may start. Only a preview run the state holds opens the gate.
    fn seen(&mut self, run: &str) {
        if self
            .runs
            .iter()
            .any(|kept| kept.preview && kept.error.is_none() && kept.id == run)
        {
            self.preview_seen = Some(run.to_owned());
        }
    }

    /// Keeps the newest `RUN_LIMIT` runs. The seen preview stays among them however old it gets, because the gate is
    /// believed only while the state holds that run (`validate`); the oldest other run goes in its place.
    fn record(&mut self, mut run: Run) {
        // Kept rows give way, never a removed one.
        let removed = |row: &RunRow| row.outcome == "removed";
        let mut room = ROW_LIMIT.saturating_sub(run.rows.iter().filter(|row| removed(row)).count());
        run.rows.retain(|row| {
            let stays = removed(row) || room > 0;
            room = room.saturating_sub(usize::from(!removed(row)));
            stays
        });
        self.runs.insert(0, run);
        while self.runs.len() > RUN_LIMIT {
            let Some(oldest) = self
                .runs
                .iter()
                .rposition(|kept| !self.is_seen_preview(kept))
            else {
                break;
            };
            self.runs.remove(oldest);
        }
    }

    fn is_seen_preview(&self, run: &Run) -> bool {
        run.preview && run.error.is_none() && self.preview_seen.as_deref() == Some(run.id.as_str())
    }
}

// Creating the first file also writes it. Serialize that with the settings and run history,
// otherwise an initial report and a first policy change can overwrite one another.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reads the state; a missing file starts it now (the upgrade). A file that cannot be read is an error, never a reset:
/// a reset would forget the person's switches and reopen the preview gate.
pub fn read_state(file: &Path, now: u64) -> Result<State, Fault> {
    let _held = LOCK.relock();
    read_locked(file, now)
}

fn read_locked(file: &Path, now: u64) -> Result<State, Fault> {
    match std::fs::read(file) {
        Ok(bytes) => parse_state(file, &bytes, now),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let state = State::fresh(now);
            write_state(file, &state)?;
            Ok(state)
        }
        Err(error) => Err(super::tree::fault(&error, "open", file)),
    }
}

pub(super) fn parse_state(file: &Path, bytes: &[u8], now: u64) -> Result<State, Fault> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| Fault::new("corrupt", format!("{}: {error}", file.display())))?;
    let mut state: State = serde_json::from_value(value.clone())
        .map_err(|error| Fault::new("corrupt", format!("{}: {error}", file.display())))?;
    state.rules = Rules::normalize(field(&value, "rules"));
    forget_lost_preview(&mut state);
    validate(&state, now)
        .map_err(|why| Fault::new("corrupt", format!("{}: {why}", file.display())))?;
    Ok(state)
}

/// Momo up to 0.7.1 let the seen preview age out of a full history (`record` kept the newest `RUN_LIMIT` runs,
/// whatever they were), so every run after the twentieth found the file corrupt and kept everything. A full history
/// without its seen preview is that file. Nothing in it proves the person saw a preview any more, so the gate closes
/// again: the switches, projects and runs stay, the next run is a preview, and removal waits until it is seen.
/// `record` keeps the seen preview from now on.
fn forget_lost_preview(state: &mut State) {
    if state.runs.len() >= RUN_LIMIT
        && state
            .preview_seen
            .as_deref()
            .is_some_and(|seen| !seen.trim().is_empty())
        && !state.runs.iter().any(|run| state.is_seen_preview(run))
    {
        state.preview_seen = None;
    }
}

/// What a state file must say to be believed: this version, an upgrade time that is a time and not in the future, runs
/// that each have an id, and a seen preview that is an id and one of its own preview runs. Anything else keeps the gate
/// shut (the caller keeps all): a blank seen preview never matches a blank run into opening it.
fn validate(state: &State, now: u64) -> Result<(), String> {
    if state.version != STATE_VERSION {
        return Err(format!("version {} is not {STATE_VERSION}", state.version));
    }
    if state.upgrade_at == 0 || state.upgrade_at > now.saturating_add(24 * 60 * 60 * 1000) {
        return Err(format!(
            "upgradeAt {} is not a time this computer has seen",
            state.upgrade_at
        ));
    }
    if state.runs.iter().any(|run| run.id.trim().is_empty()) {
        return Err("a run has no id".to_owned());
    }
    if let Some(seen) = &state.preview_seen
        && (seen.trim().is_empty() || !state.runs.iter().any(|run| state.is_seen_preview(run)))
    {
        return Err(format!("previewSeen {seen:?} names no preview run"));
    }
    Ok(())
}

fn write_state(file: &Path, state: &State) -> Result<(), Fault> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| super::tree::fault(&error, "mkdir", parent))?;
    }
    let bytes = serde_json::to_vec_pretty(state).map_err(Fault::io)?;
    write_atomic(file, &bytes, 0o600, 0o700, &Scope::detached()).map(|_| ())
}

/// Read, change and write the state under one lock (the runner and the settings write it).
fn update<T>(
    file: &Path,
    now: u64,
    change: impl FnOnce(&mut State) -> T,
) -> Result<(State, T), Fault> {
    let _held = LOCK.relock();
    let mut state = read_locked(file, now)?;
    let answer = change(&mut state);
    let waiting = removals::unsaved(file);
    let count = waiting.len();
    state.removals.extend(waiting);
    // Never write what the next read would find corrupt (a run without an id).
    validate(&state, now).map_err(|why| Fault::new("invalid_state", why))?;
    write_state(file, &state)?;
    removals::saved(file, count);
    Ok((state, answer))
}

// ---------------------------------------------------------------------------------------------------------------
// The plan: every workspace scanned and judged.

/// What main knows that git does not.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Facts {
    /// Latest session activity per folder (epoch ms).
    #[serde(default)]
    pub activity: BTreeMap<String, f64>,
    /// Worktrees a routine's run ran in, of runs that ended.
    #[serde(default)]
    pub automation_runs: Vec<String>,
    /// The ledger of who made which worktree (`provenance.rs`): a workspace counts as a run's or a released worker's
    /// only when its own git dir still holds the token the ledger gave it when that maker made it. None: nobody's.
    #[serde(default)]
    pub provenance: Option<String>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlanRow {
    #[serde(flatten)]
    pub candidate: Candidate,
    pub rule_reasons: Vec<RuleReason>,
    pub last_activity_at: f64,
    pub verdict: Verdict,
    /// Delete the branch with the folder: only one proved merged.
    pub delete_branch: bool,
    /// Who it was when judged (a delete verdict only): the removal refuses anything else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity: Option<super::removal::Identity>,
    /// Its rules say `keepWhen: uncommitted`: ignored files do not keep it.
    pub ignored_ok: bool,
    /// The maker's token its git dir held when judged (`provenance.rs`): the removal goes only while it still does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub maker_token: Option<String>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub evaluated_at: u64,
    /// The first run after the upgrade: show, remove nothing.
    pub preview: bool,
    pub rows: Vec<PlanRow>,
}

fn same(a: &str, b: &str) -> bool {
    cleanup::holds(a, b) && cleanup::holds(b, a)
}

/// Epoch ms of the newest of: the HEAD commit, the worktree's git dir (made with it), its HEAD, index and reflog,
/// and the folder itself. A workspace just made reads as just active.
async fn git_activity(git: &Git, path: &str) -> Option<f64> {
    let commit = git
        .text(path, &["log", "-1", "--format=%ct", "HEAD"])
        .await
        .ok()
        .and_then(|text| text.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite())?;
    let dir = PathBuf::from(super::facts::git_dir(git, path).await.ok()?);
    let folder = PathBuf::from(path);
    blocking(move || {
        let mut newest = commit * 1000.0;
        let log = dir.join("logs/HEAD");
        for file in [
            folder,
            dir.join("HEAD"),
            dir.join("index"),
            dir,
            log.clone(),
        ] {
            let meta = match std::fs::metadata(&file) {
                Ok(meta) => meta,
                // Reflogs may be disabled. A failed read of an existing stamp is not evidence of idleness.
                Err(e) if file == log && e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return None,
            };
            let since = meta
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            newest = newest.max(since.as_secs_f64() * 1000.0);
        }
        Some(newest)
    })
    .await
    .ok()
    .flatten()
}

/// Scans `targets` with `context` and judges each under `state`'s rules at `now`.
pub async fn plan(
    git: &Git,
    state: &State,
    targets: Vec<Target>,
    context: &Context,
    facts: &Facts,
    now: u64,
    scope: &Scope,
) -> Result<Plan, Fault> {
    let scan = cleanup::scan(git, targets, context, scope).await?;
    let ledger = super::provenance::ledger(facts.provenance.as_deref());
    #[allow(clippy::cast_precision_loss)]
    let (now_ms, floor) = (now as f64, state.upgrade_at as f64);
    let mut rows = Vec::with_capacity(scan.candidates.len());
    for candidate in scan.candidates {
        let path = candidate.target.path.clone();
        // Who made it, by the token in its own git dir; a path alone (a run's folder, a closed child's) says nothing.
        let maker = if candidate.target.main
            || candidate.target.repo.is_none()
            || !ledger.iter().any(|entry| same(&entry.path, &path))
        {
            None
        } else {
            match super::removal::identity(git, &path).await {
                Ok(identity) => super::provenance::maker_of(&ledger, &identity.admin)
                    .filter(|entry| same(&entry.path, &path)),
                Err(_) => None,
            }
        };
        let automation = maker
            .as_ref()
            .is_some_and(|maker| maker.kind == super::provenance::AUTOMATION_RUN)
            && facts.automation_runs.iter().any(|run| same(run, &path));
        let worker = maker.as_ref().is_some_and(|maker| {
            maker.kind == super::provenance::ORCHESTRATION_WORKER && maker.released_at.is_some()
        });
        let rule_reasons = reasons(&candidate, automation, worker);
        // A session used anywhere inside the folder counts, not only one opened at its exact path.
        let sessions = facts
            .activity
            .iter()
            .filter(|(folder, _)| cleanup::holds(&path, folder))
            .map(|(_, at)| *at)
            .fold(0.0_f64, f64::max);
        let last_activity_at = if candidate.target.main || candidate.target.repo.is_none() {
            now_ms
        } else {
            git_activity(git, &path)
                .await
                .unwrap_or(now_ms)
                .max(sessions)
                .max(floor)
        };
        let resolved = state.resolve(candidate.target.repo.as_deref());
        let mut verdict = evaluate(
            &Input {
                reasons: &rule_reasons,
                blockers: &candidate.blockers,
                last_activity: last_activity_at,
            },
            &resolved,
            now_ms,
        );
        // A delete carries who the workspace is now; one whose identity cannot be read is kept.
        let identity = match verdict {
            Verdict::Delete { reason } => match super::removal::identity(git, &path).await {
                Ok(identity)
                    if same(&identity.path, &path)
                        && candidate
                            .target
                            .repo
                            .as_ref()
                            .is_some_and(|repo| same(repo, &identity.primary))
                        && identity.branch == candidate.target.branch
                        && identity
                            .branch
                            .as_ref()
                            .is_none_or(|_| identity.tip.as_ref() == Some(&identity.head)) =>
                {
                    Some(identity)
                }
                _ => {
                    verdict = Verdict::Keep {
                        cause: KeepCause::GitUnknown,
                        reason: Some(reason),
                        waiting: None,
                    };
                    None
                }
            },
            Verdict::Keep { .. } => None,
        };
        rows.push(PlanRow {
            // A preview also describes the eventual branch action. Only a
            // deletion has a fresh identity, which must still match the scan.
            delete_branch: candidate.retire_branch()
                && identity
                    .as_ref()
                    .is_none_or(|current| current.branch == candidate.target.branch),
            candidate,
            rule_reasons,
            last_activity_at,
            verdict,
            identity,
            ignored_ok: resolved.rules.keep_when == KeepWhen::Uncommitted,
            maker_token: maker.map(|maker| maker.token),
        });
    }
    Ok(Plan {
        evaluated_at: now,
        preview: !state.may_remove(),
        rows,
    })
}

// ---------------------------------------------------------------------------------------------------------------
// Requests.

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileParams {
    file: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PolicyParams {
    file: String,
    /// The global rules, as the settings sent them (normalized here).
    #[serde(default)]
    rules: Option<Value>,
    /// One project's override; `policy: null` returns it to the global rules.
    #[serde(default)]
    project: Option<ProjectChange>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectChange {
    repo: String,
    #[serde(default)]
    policy: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlanParams {
    git: Runner,
    file: String,
    worktrees: Vec<Target>,
    #[serde(default)]
    context: Context,
    #[serde(default)]
    facts: Facts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordParams {
    file: String,
    run: Run,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeenParams {
    file: String,
    run: String,
}

fn project_policy(value: &Value) -> Option<ProjectPolicy> {
    match field(value, "mode").as_str()? {
        "off" => Some(ProjectPolicy::Off),
        "custom" => Some(ProjectPolicy::Custom {
            rules: Rules::normalize(field(value, "rules")),
        }),
        _ => None,
    }
}

pub(super) fn register(registry: &mut Registry) {
    handle!(registry, "disk.cleanupState", |call| async move {
        let params: FileParams = call.params()?;
        let now = crate::clock::now_ms();
        blocking(move || Reply::json(&read_state(Path::new(&params.file), now)?)).await?
    });
    handle!(registry, "disk.cleanupPolicy", |call| async move {
        let params: PolicyParams = call.params()?;
        blocking(move || {
            let project = params.project.as_ref().map(|change| {
                (
                    change.repo.as_str(),
                    change.policy.as_ref().unwrap_or(&Value::Null),
                )
            });
            Reply::json(&set_policy(
                Path::new(&params.file),
                params.rules.as_ref(),
                project,
            )?)
        })
        .await?
    });
    handle!(registry, "disk.cleanupPlan", |call| async move {
        let params: PlanParams = call.params()?;
        let git = Git::new(params.git, call.scope.clone());
        let now = crate::clock::now_ms();
        let file = PathBuf::from(&params.file);
        let state = blocking(move || read_state(&file, now)).await??;
        Reply::json(
            &plan(
                &git,
                &state,
                params.worktrees,
                &params.context,
                &params.facts,
                now,
                &call.scope,
            )
            .await?,
        )
    });
    handle!(registry, "disk.cleanupRecord", |call| async move {
        let params: RecordParams = call.params()?;
        let now = crate::clock::now_ms();
        blocking(move || {
            let (state, ()) = update(Path::new(&params.file), now, |state| {
                state.record(params.run)
            })?;
            Reply::json(&state)
        })
        .await?
    });
    handle!(registry, "disk.cleanupPreviewSeen", |call| async move {
        let params: SeenParams = call.params()?;
        blocking(move || Reply::json(&preview_seen(Path::new(&params.file), &params.run)?)).await?
    });
}

/// Both the desktop IPC and the scheduled runner write under the state lock.
pub fn set_policy(
    file: &Path,
    rules: Option<&Value>,
    project: Option<(&str, &Value)>,
) -> Result<State, Fault> {
    let (state, ()) = update(file, crate::clock::now_ms(), |state| {
        if let Some(rules) = rules {
            state.rules = Rules::normalize(rules);
        }
        if let Some((repo, policy)) = project {
            match project_policy(policy) {
                Some(policy) => {
                    state.projects.insert(repo.into(), policy);
                }
                None => {
                    state.projects.remove(repo);
                }
            }
        }
    })?;
    Ok(state)
}

pub fn preview_seen(file: &Path, run: &str) -> Result<State, Fault> {
    let (state, ()) = update(file, crate::clock::now_ms(), |state| state.seen(run))?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const HOUR: f64 = 60.0 * 60.0 * 1000.0;
    const NOW: f64 = 1_000.0 * DAY_MS;

    fn global() -> Resolved {
        Resolved {
            project_off: false,
            rules: Rules::default(),
        }
    }

    fn judge(
        reasons: &[RuleReason],
        blockers: &[Blocker],
        idle: f64,
        policy: &Resolved,
    ) -> Verdict {
        evaluate(
            &Input {
                reasons,
                blockers,
                last_activity: NOW - idle,
            },
            policy,
            NOW,
        )
    }

    fn kept_for(verdict: Verdict) -> KeepCause {
        match verdict {
            Verdict::Keep { cause, .. } => cause,
            Verdict::Delete { reason } => panic!("deleted for {reason:?}"),
        }
    }

    #[test]
    fn the_owners_defaults_are_every_rule_but_inactive_with_orcas_thresholds() {
        let rules = Rules::default();
        assert!(rules.merged.enabled && rules.unchanged.enabled);
        assert!(rules.automation_runs.enabled && rules.orchestration_workers.enabled);
        assert!(!rules.inactive.enabled);
        assert_eq!(
            (rules.unchanged.after_days, rules.inactive.after_days),
            (1, 30)
        );
        assert_eq!(rules.keep_when, KeepWhen::AnyLocalFiles);
        // Each field is repaired on its own; days are rounded and clamped to 1..=3650.
        let repaired = Rules::normalize(&json!({
            "merged": { "enabled": false },
            "unchanged": { "enabled": "yes", "afterDays": 0.2 },
            "inactive": { "enabled": true, "afterDays": 99999 },
            "keepWhen": "uncommitted",
        }));
        assert!(!repaired.merged.enabled);
        assert!(repaired.unchanged.enabled);
        assert_eq!(repaired.unchanged.after_days, 1);
        assert_eq!(repaired.inactive.after_days, 3650);
        assert_eq!(repaired.keep_when, KeepWhen::Uncommitted);
        assert!(repaired.automation_runs.enabled);
    }

    #[test]
    fn each_rule_matches_by_its_own_definition() {
        for reason in [
            RuleReason::Merged,
            RuleReason::AutomationRun,
            RuleReason::OrchestrationWorker,
        ] {
            assert_eq!(
                judge(&[reason], &[], 2.0 * HOUR, &global()),
                Verdict::Delete { reason }
            );
        }
        // Unchanged waits out `afterDays` (1) since the last activity: made 23 hours ago, it stays.
        assert_eq!(
            judge(&[RuleReason::Unchanged], &[], 23.0 * HOUR, &global()),
            Verdict::Keep {
                cause: KeepCause::Waiting,
                reason: None,
                waiting: Some(Waiting {
                    elapsed_days: 0,
                    after_days: 1
                }),
            }
        );
        assert_eq!(
            judge(&[RuleReason::Unchanged], &[], DAY_MS + 1.0, &global()),
            Verdict::Delete {
                reason: RuleReason::Unchanged
            }
        );
        // Inactive is off by default; on, it matches any workspace idle past its days.
        assert_eq!(
            kept_for(judge(&[], &[], 40.0 * DAY_MS, &global())),
            KeepCause::NoRuleMatched
        );
        let mut on = global();
        on.rules.inactive.enabled = true;
        assert_eq!(
            judge(&[], &[], 31.0 * DAY_MS, &on),
            Verdict::Delete {
                reason: RuleReason::Inactive
            }
        );
        // A rule switched off matches nothing.
        let mut off = global();
        off.rules.merged.enabled = false;
        assert_eq!(
            kept_for(judge(&[RuleReason::Merged], &[], DAY_MS, &off)),
            KeepCause::NoRuleMatched
        );
    }

    #[test]
    fn a_workspace_used_or_made_within_the_hour_stays_whatever_matched() {
        assert_eq!(
            judge(&[RuleReason::Merged], &[], 60.0 * 1000.0, &global()),
            Verdict::Keep {
                cause: KeepCause::RecentlyActive,
                reason: Some(RuleReason::Merged),
                waiting: None
            }
        );
    }

    #[test]
    fn each_protection_keeps_a_matched_workspace_by_its_own_cause() {
        for (blocker, cause) in PROTECTIONS {
            assert_eq!(
                judge(&[RuleReason::Merged], &[blocker], DAY_MS, &global()),
                Verdict::Keep {
                    cause,
                    reason: Some(RuleReason::Merged),
                    waiting: None
                },
                "{blocker:?}"
            );
        }
        for blocker in [Blocker::MainWorktree, Blocker::FolderRepo] {
            assert_eq!(
                kept_for(judge(&[RuleReason::Merged], &[blocker], DAY_MS, &global())),
                KeepCause::NotRemovable
            );
        }
        assert_eq!(
            kept_for(judge(
                &[RuleReason::Merged],
                &[Blocker::Pinned],
                DAY_MS,
                &global()
            )),
            KeepCause::Pinned
        );
        // `keepWhen: uncommitted` lets ignored files go; uncommitted work still keeps it.
        let mut lenient = global();
        lenient.rules.keep_when = KeepWhen::Uncommitted;
        assert_eq!(
            judge(
                &[RuleReason::Merged],
                &[Blocker::IgnoredFiles],
                DAY_MS,
                &lenient
            ),
            Verdict::Delete {
                reason: RuleReason::Merged
            }
        );
        assert_eq!(
            kept_for(judge(
                &[RuleReason::Merged],
                &[Blocker::DirtyFiles],
                DAY_MS,
                &lenient
            )),
            KeepCause::UncommittedChanges
        );
    }

    #[test]
    fn a_project_overrides_the_global_rules_off_or_with_its_own() {
        let mut state = State::fresh(0);
        let mut custom = Rules::default();
        custom.merged.enabled = false;
        state.projects.insert("/r/off".into(), ProjectPolicy::Off);
        state
            .projects
            .insert("/r/custom".into(), ProjectPolicy::Custom { rules: custom });
        let merged = [RuleReason::Merged];
        assert_eq!(
            kept_for(judge(&merged, &[], DAY_MS, &state.resolve(Some("/r/off")))),
            KeepCause::ProjectOff
        );
        assert_eq!(
            kept_for(judge(
                &merged,
                &[],
                DAY_MS,
                &state.resolve(Some("/r/custom"))
            )),
            KeepCause::NoRuleMatched
        );
        assert_eq!(
            judge(&merged, &[], DAY_MS, &state.resolve(Some("/r/other"))),
            Verdict::Delete {
                reason: RuleReason::Merged
            }
        );
        let mut none = Rules::default();
        none.merged.enabled = false;
        none.unchanged.enabled = false;
        none.automation_runs.enabled = false;
        none.orchestration_workers.enabled = false;
        let rules_off = Resolved {
            project_off: false,
            rules: none,
        };
        assert_eq!(
            kept_for(judge(&merged, &[], DAY_MS, &rules_off)),
            KeepCause::RulesOff
        );
        assert_eq!(
            project_policy(
                &json!({ "mode": "custom", "rules": { "merged": { "enabled": false } } })
            ),
            Some(ProjectPolicy::Custom { rules: custom })
        );
        assert_eq!(project_policy(&json!({ "mode": "nonsense" })), None);
    }

    /// Review row 17: Off is off. With every global rule off, a project's own rules do not run.
    #[test]
    fn with_every_global_rule_off_no_project_rule_runs() {
        let mut state = State::fresh(0);
        state.rules.merged.enabled = false;
        state.rules.unchanged.enabled = false;
        state.rules.automation_runs.enabled = false;
        state.rules.orchestration_workers.enabled = false;
        state.projects.insert(
            "/r".into(),
            ProjectPolicy::Custom {
                rules: Rules::default(),
            },
        );
        assert_eq!(
            kept_for(judge(
                &[RuleReason::Merged],
                &[],
                DAY_MS,
                &state.resolve(Some("/r"))
            )),
            KeepCause::RulesOff
        );
    }

    /// Review row 15 and principle 9: used within the hour anywhere inside the folder keeps it.
    #[test]
    fn a_session_used_inside_the_folder_keeps_it_and_unknown_facts_keep_it() {
        for (blocker, cause) in [
            (Blocker::RecentVisibleContext, KeepCause::RecentlyActive),
            (Blocker::ProcessUnknown, KeepCause::ProcessUnknown),
            (Blocker::SessionsUnknown, KeepCause::SessionsUnknown),
            (Blocker::Submodules, KeepCause::Submodules),
            (Blocker::ArchiveHook, KeepCause::ArchiveHook),
            (Blocker::SavedRef, KeepCause::SavedRef),
        ] {
            assert_eq!(
                kept_for(judge(&[RuleReason::Merged], &[blocker], DAY_MS, &global())),
                cause,
                "{blocker:?}"
            );
        }
    }

    /// Review row 18: a state file that parses but says something impossible keeps the gate shut.
    #[test]
    fn a_state_file_with_an_impossible_gate_or_time_is_corrupt() {
        let dir = temp("validate");
        let file = dir.join("cleanup.json");
        let good = State::fresh(1_000);
        for (name, broken) in [
            ("empty preview", {
                let mut state = good.clone();
                state.preview_seen = Some(String::new());
                state
            }),
            ("blank preview", {
                let mut state = good.clone();
                state.preview_seen = Some("  ".into());
                state
            }),
            ("empty preview naming an empty preview run", {
                let mut state = good.clone();
                state.runs = vec![run("", true)];
                state.preview_seen = Some(String::new());
                state
            }),
            ("blank preview naming a blank preview run", {
                let mut state = good.clone();
                state.runs = vec![run(" ", true)];
                state.preview_seen = Some(" ".into());
                state
            }),
            ("run without an id", {
                let mut state = good.clone();
                state.runs = vec![run("p1", true), run("", false)];
                state.preview_seen = Some("p1".into());
                state
            }),
            ("unknown preview", {
                let mut state = good.clone();
                state.preview_seen = Some("p9".into());
                state
            }),
            ("no upgrade time", {
                let mut state = good.clone();
                state.upgrade_at = 0;
                state
            }),
            ("future upgrade", {
                let mut state = good.clone();
                state.upgrade_at = 10 * DAY_MS as u64;
                state
            }),
            ("other version", {
                let mut state = good.clone();
                state.version = 9;
                state
            }),
        ] {
            std::fs::write(&file, serde_json::to_vec(&broken).unwrap()).unwrap();
            assert!(read_state(&file, 2_000).is_err(), "{name}");
        }
        // A run without an id is never written, so the file stays one the next read believes.
        std::fs::write(&file, serde_json::to_vec(&good).unwrap()).unwrap();
        assert!(update(&file, 2_000, |state| state.record(run(" ", true))).is_err());
        assert!(read_state(&file, 2_000).unwrap().runs.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_released_worker_counts_once_its_work_landed() {
        let candidate = |reasons: Vec<Reason>| Candidate {
            target: Target {
                path: "/wt".into(),
                repo: Some("/r".into()),
                repo_name: None,
                branch: Some("omp/agent/x".into()),
                main: false,
            },
            reasons,
            blockers: Vec::new(),
            removable: true,
            dirty_file_count: 0,
            unpushed_count: None,
            at_risk_files: Vec::new(),
            at_risk_count: 0,
            processes_known: true,
        };
        assert_eq!(
            reasons(&candidate(Vec::new()), false, true),
            Vec::<RuleReason>::new()
        );
        assert_eq!(
            reasons(&candidate(vec![Reason::Unchanged]), true, true),
            vec![
                RuleReason::Unchanged,
                RuleReason::AutomationRun,
                RuleReason::OrchestrationWorker
            ]
        );
    }

    fn run(id: &str, preview: bool) -> Run {
        Run {
            id: id.into(),
            trigger: "startup".into(),
            started_at: 1,
            finished_at: 2,
            preview,
            counts: BTreeMap::new(),
            freed_bytes: 0,
            rows: Vec::new(),
            error: None,
        }
    }

    #[test]
    fn the_state_starts_at_the_upgrade_previews_first_and_keeps_twenty_runs() {
        let dir = temp("state");
        let file = dir.join("disk-care").join("cleanup.json");
        let first = read_state(&file, 5_000).unwrap();
        assert_eq!(first.upgrade_at, 5_000);
        assert!(!first.may_remove());
        // Read again later: the upgrade time does not move.
        assert_eq!(read_state(&file, 9_000).unwrap().upgrade_at, 5_000);
        update(&file, 9_000, |state| state.record(run("p1", true))).unwrap();
        // Only a preview the state holds opens the gate.
        let (state, ()) = update(&file, 9_000, |state| state.seen("nope")).unwrap();
        assert!(!state.may_remove());
        update(&file, 9_000, |state| state.seen("p1")).unwrap();
        // Every hourly run reads the file it wrote before: the seen preview outlives the twenty newest runs.
        for n in 0..30 {
            let (state, ()) = update(&file, 9_000, |state| {
                state.record(run(&format!("r{n}"), false));
            })
            .unwrap();
            assert!(state.may_remove(), "run {n}");
            assert!(state.runs.len() <= RUN_LIMIT, "run {n}");
            assert_eq!(state.runs[0].id, format!("r{n}"));
            let read =
                read_state(&file, 9_000).unwrap_or_else(|fault| panic!("run {n}: {fault:?}"));
            assert_eq!(read.preview_seen.as_deref(), Some("p1"));
            assert!(read.runs.iter().any(|kept| kept.preview && kept.id == "p1"));
        }
        let state = read_state(&file, 9_000).unwrap();
        assert_eq!(state.runs.len(), RUN_LIMIT);
        assert_eq!(state.runs.last().unwrap().id, "p1");
        assert_eq!(state.runs[RUN_LIMIT - 2].id, "r11");
        // A file that cannot be read is an error, never a silent reset of the switches and the gate.
        std::fs::write(&file, b"{").unwrap();
        assert!(read_state(&file, 9_000).is_err());
    }

    #[test]
    fn a_removed_row_outlives_the_row_limit_the_run_limit_and_a_failed_write() {
        let dir = temp("removals");
        let file = dir.join("cleanup.json");
        let row = |n: usize, outcome: &str| RunRow {
            path: format!("/{outcome}/{n}"),
            repo_name: None,
            branch: None,
            outcome: outcome.into(),
            reason: None,
            keep_cause: None,
            kept_on_recheck: None,
            branch_kept: None,
            size_bytes: None,
            error: None,
        };
        let removal = |path: &str| Removal {
            source: "worktree-landed",
            path: Some(path.into()),
            folder_removed: true,
            ..Default::default()
        };
        // A file from before the record, without the field.
        read_state(&file, 1_000).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("removals"));
        record_removal(&file, &removal("/first"));
        let mut long = run("long", false);
        long.rows = (0..ROW_LIMIT + 50).map(|n| row(n, "kept")).collect();
        long.rows.push(row(0, "removed"));
        let (state, ()) = update(&file, 1_000, |state| state.record(long)).unwrap();
        assert_eq!(state.runs[0].rows.len(), ROW_LIMIT);
        assert_eq!(state.runs[0].rows.last().unwrap().path, "/removed/0");
        for n in 0..=RUN_LIMIT {
            let next = run(&format!("r{n}"), false);
            update(&file, 1_000, |state| state.record(next)).unwrap();
        }
        // Nothing can be written while the file cannot be read. The row waits for the next write.
        let good = std::fs::read(&file).unwrap();
        std::fs::write(&file, "{").unwrap();
        record_removal(&file, &removal("/second"));
        assert_eq!(std::fs::read(&file).unwrap(), b"{");
        std::fs::write(&file, good).unwrap();
        record_removal(&file, &removal("/third"));
        let state = read_state(&file, 1_000).unwrap();
        assert!(state.runs.iter().all(|run| run.id != "long"));
        let paths: Vec<_> = state.removals.iter().map(|row| &row["path"]).collect();
        assert_eq!(paths, ["/first", "/second", "/third"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The file Momo up to 0.7.1 wrote after its twentieth run since the preview: a full history that lost the seen
    /// preview. It reads at once, with every switch and run, but nothing proves a preview was seen: the gate is shut
    /// until the person sees a new one, which then outlives the runs after it. A short history naming a run it lacks is
    /// still corrupt.
    #[test]
    fn a_full_history_that_lost_its_seen_preview_reads_with_the_gate_shut() {
        let dir = temp("aged-out");
        let file = dir.join("cleanup.json");
        let mut legacy = State::fresh(1_000);
        legacy.rules.inactive.enabled = true;
        legacy.projects.insert("/r".into(), ProjectPolicy::Off);
        legacy.preview_seen = Some("p1".into());
        legacy.runs = (0..RUN_LIMIT)
            .rev()
            .map(|n| run(&format!("r{n}"), false))
            .collect();
        std::fs::write(&file, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let healed = read_state(&file, 2_000).unwrap();
        assert!(!healed.may_remove());
        assert_eq!(healed.preview_seen, None);
        assert_eq!(healed.rules, legacy.rules);
        assert_eq!(healed.projects, legacy.projects);
        assert_eq!(healed.runs, legacy.runs);
        // A seen id that names a run which is not a preview proves nothing either.
        let mut not_preview = legacy.clone();
        not_preview.preview_seen = Some("r3".into());
        std::fs::write(&file, serde_json::to_vec(&not_preview).unwrap()).unwrap();
        assert!(!read_state(&file, 2_000).unwrap().may_remove());
        // Every hourly run reads it without an error and stays shut until a preview is seen.
        for n in RUN_LIMIT..RUN_LIMIT + 5 {
            let (state, ()) = update(&file, 2_000, |state| {
                state.record(run(&format!("r{n}"), false))
            })
            .unwrap_or_else(|fault| panic!("run {n}: {fault:?}"));
            assert!(!state.may_remove(), "run {n}");
            assert_eq!(state.runs.len(), RUN_LIMIT);
        }
        update(&file, 2_000, |state| state.record(run("p2", true))).unwrap();
        let (state, ()) = update(&file, 2_000, |state| state.seen("p2")).unwrap();
        assert!(state.may_remove());
        for n in 0..30 {
            let (state, ()) = update(&file, 2_000, |state| {
                state.record(run(&format!("s{n}"), false))
            })
            .unwrap_or_else(|fault| panic!("run {n}: {fault:?}"));
            assert!(state.may_remove(), "run {n}");
            assert_eq!(state.runs.len(), RUN_LIMIT);
        }
        assert!(read_state(&file, 2_000).unwrap().may_remove());
        let mut short = legacy.clone();
        short.runs.truncate(RUN_LIMIT - 1);
        std::fs::write(&file, serde_json::to_vec(&short).unwrap()).unwrap();
        assert!(read_state(&file, 2_000).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("momo-rules-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        super::super::removal::tests::real(&root)
    }

    fn git_run(dir: &Path, args: &[&str]) {
        super::super::removal::tests::run(dir, args);
    }

    /// Re-review B9: a finished routine run names only the folder it ran in; a personal worktree made later at that path
    /// is not the run's, and the automation rule never takes it.
    #[tokio::test]
    async fn a_personal_worktree_at_a_finished_runs_path_is_not_the_runs() {
        let root = temp("automation");
        let (repo, wt) = super::super::removal::tests::repo_with(&root, "routine", "personal");
        let path = wt.to_string_lossy().into_owned();
        let facts: Facts = serde_json::from_value(json!({ "automationRuns": [path] })).unwrap();
        let state = read_state(&root.join("cleanup.json"), 1).unwrap();
        let targets = vec![Target {
            path: path.clone(),
            repo: Some(repo.to_string_lossy().into_owned()),
            repo_name: None,
            branch: Some("personal".into()),
            main: false,
        }];
        let context = Context {
            terminals_known: true,
            sessions_known: true,
            ..Context::default()
        };
        let git = crate::git::run::test_support::git();
        let now = crate::clock::now_ms();
        let planned = plan(
            &git,
            &state,
            targets,
            &context,
            &facts,
            now,
            &Scope::detached(),
        )
        .await
        .unwrap();
        assert!(
            !planned.rows[0]
                .rule_reasons
                .contains(&RuleReason::AutomationRun),
            "{:?}",
            planned.rows[0].rule_reasons
        );
        std::fs::remove_dir_all(&root).ok();
    }

    /// Re-review B9 and B10: a worktree counts as a finished run's, or a released worker's, by the token its maker left
    /// in its own git dir when it made it, never by its path: a worktree made later at the same path is nobody's, and
    /// its removal by an older plan's token is refused.
    #[tokio::test]
    async fn the_maker_of_a_worktree_is_its_token_not_its_path() {
        use super::super::provenance::{self, AUTOMATION_RUN, ORCHESTRATION_WORKER};
        use super::super::removal::tests::{repo_with, run};
        let root = temp("maker");
        let (repo, run_wt) = repo_with(&root, "run", "routine-run");
        let (_, worker) = repo_with(&root, "worker", "omp/agent/w");
        let ledger = root.join("disk-care").join("provenance.json");
        let git = crate::git::run::test_support::git();
        let s = |path: &Path| path.to_string_lossy().into_owned();
        provenance::mark(&git, &ledger, &s(&run_wt), AUTOMATION_RUN, "schedule-1")
            .await
            .unwrap();
        provenance::mark(&git, &ledger, &s(&worker), ORCHESTRATION_WORKER, "tab-1")
            .await
            .unwrap();
        let mut context = Context {
            terminals_known: true,
            sessions_known: true,
            ..Context::default()
        };
        let journal = root.join("schedules.json");
        let ended = crate::clock::iso(crate::clock::now_ms());
        let save = |owner: &str, status: &str| {
            std::fs::write(
                &journal,
                json!({"runs":[{"worktree":s(&run_wt),
                "scheduleId":owner,"status":status,"endedAt":ended}]})
                .to_string(),
            )
            .unwrap();
        };
        save("different", "success");
        assert!(
            Facts::from_profile(&root, &mut context)
                .unwrap()
                .automation_runs
                .is_empty()
        );
        save("schedule-1", "running");
        assert!(
            Facts::from_profile(&root, &mut context)
                .unwrap()
                .automation_runs
                .is_empty()
        );
        assert_eq!(context.open, vec![s(&run_wt)]);
        context.open.clear();
        save("schedule-1", "success");
        let facts = Facts::from_profile(&root, &mut context).unwrap();
        assert_eq!(facts.automation_runs, vec![s(&run_wt)]);
        let target = |path: &Path, branch: &str| Target {
            path: s(path),
            repo: Some(s(&repo)),
            repo_name: None,
            branch: Some(branch.into()),
            main: false,
        };
        let state = read_state(&root.join("cleanup.json"), 1).unwrap();
        let planned = |targets: Vec<Target>| {
            let (git, state, context, facts) = (&git, &state, &context, &facts);
            async move {
                plan(
                    git,
                    state,
                    targets,
                    context,
                    facts,
                    crate::clock::now_ms(),
                    &Scope::detached(),
                )
                .await
                .unwrap()
            }
        };
        let rows = planned(vec![
            target(&run_wt, "routine-run"),
            target(&worker, "omp/agent/w"),
        ])
        .await
        .rows;
        assert!(rows[0].rule_reasons.contains(&RuleReason::AutomationRun));
        assert!(rows[0].maker_token.is_some());
        // The worker's tab still runs: not a released worker yet.
        assert!(
            !rows[1]
                .rule_reasons
                .contains(&RuleReason::OrchestrationWorker)
        );
        provenance::release(&ledger, ORCHESTRATION_WORKER, "tab-1", 5).unwrap();
        let rows = planned(vec![target(&worker, "omp/agent/w")]).await.rows;
        assert!(
            rows[0]
                .rule_reasons
                .contains(&RuleReason::OrchestrationWorker)
        );
        // A personal worktree at the run's path afterwards: nobody's, and an older plan's token cannot remove it.
        let old_token = planned(vec![target(&run_wt, "routine-run")]).await.rows[0]
            .maker_token
            .clone();
        run(&repo, &["worktree", "remove", &s(&run_wt)]);
        run(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "personal",
                &s(&run_wt),
                "main",
            ],
        );
        let rows = planned(vec![target(&run_wt, "personal")]).await.rows;
        assert!(
            rows[0].rule_reasons.is_empty()
                || !rows[0].rule_reasons.contains(&RuleReason::AutomationRun)
        );
        assert!(rows[0].maker_token.is_none());
        let request = super::super::removal::Request {
            expect: super::super::removal::identity(&git, &s(&run_wt))
                .await
                .unwrap(),
            delete_branch: false,
            ignored_ok: false,
            approved: None,
            saved_dir: None,
            maker_token: old_token,
        };
        assert!(
            super::super::removal::remove_workspace(&git, &request)
                .await
                .is_err()
        );
        assert!(run_wt.exists());
        std::fs::remove_dir_all(&root).ok();
    }

    #[tokio::test]
    async fn plans_a_real_repository_preview_first_and_floors_activity_at_the_upgrade() {
        let root = temp("plan");
        let (repo, merged) =
            super::super::removal::tests::repo_with(&root, "merged", "omp/agent/merged");
        std::fs::write(merged.join("done.txt"), "done\n").unwrap();
        git_run(&merged, &["add", "done.txt"]);
        git_run(&merged, &["commit", "-q", "-m", "done"]);
        // Squash-merged: in the default branch by content, with a commit of its own (Orca's `merged`).
        git_run(&repo, &["merge", "-q", "--squash", "omp/agent/merged"]);
        git_run(&repo, &["commit", "-q", "-m", "squash merged"]);
        let (_, personal) = super::super::removal::tests::repo_with(&root, "personal", "personal");
        let (_, unused) =
            super::super::removal::tests::repo_with(&root, "unused", "momo/agent/unused");
        let file = root.join("cleanup.json");
        let git = crate::git::run::test_support::git();
        let targets = vec![
            Target {
                path: repo.to_string_lossy().into_owned(),
                repo: Some(repo.to_string_lossy().into_owned()),
                repo_name: None,
                branch: Some("main".into()),
                main: true,
            },
            Target {
                path: merged.to_string_lossy().into_owned(),
                repo: Some(repo.to_string_lossy().into_owned()),
                repo_name: None,
                branch: Some("omp/agent/merged".into()),
                main: false,
            },
            Target {
                path: personal.to_string_lossy().into_owned(),
                repo: Some(repo.to_string_lossy().into_owned()),
                repo_name: None,
                branch: Some("personal".into()),
                main: false,
            },
            Target {
                path: unused.to_string_lossy().into_owned(),
                repo: Some(repo.to_string_lossy().into_owned()),
                repo_name: None,
                branch: Some("momo/agent/unused".into()),
                main: false,
            },
        ];
        let context = Context {
            terminals_known: true,
            sessions_known: true,
            ..Context::default()
        };
        // Upgraded two days ago, the workspace made just now: the upgrade floor is older, its own activity wins.
        let now = crate::clock::now_ms();
        let upgraded = now - 2 * 86_400_000;
        let state = read_state(&file, upgraded).unwrap();
        let plan_now = plan(
            &git,
            &state,
            targets.clone(),
            &context,
            &Facts::default(),
            now,
            &Scope::detached(),
        )
        .await
        .unwrap();
        assert!(plan_now.preview);
        assert_eq!(
            plan_now.rows[0].verdict,
            Verdict::Keep {
                cause: KeepCause::NotRemovable,
                reason: None,
                waiting: None
            }
        );
        assert_eq!(
            plan_now.rows[1].verdict,
            Verdict::Keep {
                cause: KeepCause::RecentlyActive,
                reason: Some(RuleReason::Merged),
                waiting: None
            }
        );
        assert!(plan_now.rows[1].delete_branch);
        assert!(!plan_now.rows[2].delete_branch);
        assert!(plan_now.rows[3].delete_branch);
        // Three hours on, it matches; activity never counts from before the upgrade.
        let later = now + 3 * 3_600_000;
        let plan_later = plan(
            &git,
            &state,
            targets,
            &context,
            &Facts::default(),
            later,
            &Scope::detached(),
        )
        .await
        .unwrap();
        // Where processes in a folder cannot be read (Windows), the rules keep it: an unknown is never a delete.
        #[cfg(windows)]
        assert_eq!(
            plan_later.rows[1].verdict,
            Verdict::Keep {
                cause: KeepCause::ProcessUnknown,
                reason: Some(RuleReason::Merged),
                waiting: None
            }
        );
        #[cfg(not(windows))]
        {
            assert_eq!(
                plan_later.rows[1].verdict,
                Verdict::Delete {
                    reason: RuleReason::Merged
                }
            );
            assert!(plan_later.rows[1].identity.is_some());
            assert!(plan_later.rows[1].delete_branch);
            assert!(!plan_later.rows[2].delete_branch);
        }
        #[allow(clippy::cast_precision_loss)]
        let floor = upgraded as f64;
        assert!(plan_later.rows[1].last_activity_at >= floor);
    }
}
