//! Family 3, work: judging, merging, scheduling, the review board, auto-close and the app tools.
//!
//! This file: `#evidence`, `#compare`, `#judge`, `#merge`, `#mergeable`, `#runMerge` (service.ts 3936-4164). The
//! rest of the family is in `work/`:
//! - `review`: `#reviewItem`, `reviewItems`, `review`, `familyEdits`, `#closedEdits`, `liveReview`, `#cost`,
//!   `#split` (4166-4451).
//! - `auto`: `autoClose`, `#autoDone`, `#nudgeSilent`, `#autoCloseFacts`, `#tabRow`, `#transcript`,
//!   `#deleteThrowaway`, `#autoCloseTab` (4496-4796).
//! - `schedule`: `#schedule`, `#frequencyOf`.
//! - `app`: `ServicePorts` (the `AppPorts` of this service), `#appControl`, `#rpcOn`,
//!   `#utilityTab`, `#closeUtilityTabs`, `#discardUtility` and the `T.app` / `T.appList` arms with `#appRuns`.
//! - `bots`, `items`: `momo_bot`, `momo_item` and the owner's `BotsRequest` (new in the core, no TypeScript
//!   twin).
//! - `worker_opener`: where a bot's worker reports when main names no live opener (its bot's records).
//!
//! Called of the other families (by these names): `close_tab`, `CloseHow`, `TabClose`, `remember_closed`, `fated`
//! (sessions); `journal_marks`, `report_fields`, `report` (messages).

mod app;
mod auto;
pub(super) use auto::effective_native_handle;
pub(super) use auto::{Closing, ClosingMark};
mod bot_across;
mod bot_delete;
mod bot_files;
mod bot_first_run;
mod bot_folders;
mod bot_home;
mod bot_layouts;
pub(crate) use bot_home::home_chat_title;
mod bot_memory;
mod bot_move;
mod bot_package;
mod bot_peer;
mod bot_provenance;
mod bots;
pub(crate) use bots::TIDY_PROMPT;
pub mod bots_share;
pub mod capabilities;
mod connectors;
mod item_landing;
mod item_project;
mod items;
pub mod items_feed;
mod question_history;
mod retire;
mod review;
mod room_asked;
mod room_files;
mod room_followup;
mod room_model;
mod room_relay;
mod room_reviews;
pub mod room_runs;
pub(super) mod room_transfer;
mod room_transfer_files;
mod room_ui;
mod rooms;
mod rooms_shared;
pub use rooms_shared::GroupChats;
mod schedule;
pub(super) mod skills;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::{mail_sender, mail_sender_with_upload};
mod watch;
mod worker_opener;

pub use app::{ServicePorts, UtilityTabs, command_timeout};
pub use auto::WorkerInput;
pub(super) use items::ReviewTarget;
pub use items::{item_request_key, waits_for};
pub use retire::BuildUsers;

use serde_json::json;

use super::fail::{R, fail};
use super::host::Deadline;
use super::js::{cut, len16, number, one_line};
use super::ptc::{self, OpStatus};
use super::text::{
    CheckRun, JudgeReply, checks_run, content_text, error_text, hook_failure, judge_label, label,
    parse_verdict, prediction_line, response_data, stored_title, transcript_page, waits,
};
use super::types::{AgentMessage, ControlTab, MergePrediction, StoredSession, Target, WorktreeRef};
use super::util::join;
use super::{AgentControl, SettleOwed};
use crate::git::branches::{bound_diff, merge_problem};

/// Newest transcript messages a compare reads from an open session for the checks it ran.
pub const EVIDENCE_MESSAGES: usize = 200;
/// The judge request's evidence, all sessions together; each session gets an equal share.
const JUDGE_EVIDENCE_CHARS: usize = 60_000;
/// Newest checks per session whose output the judge reads.
const JUDGE_CHECKS: usize = 4;
/// The longest report a child's `done` can carry (`MESSAGE_MAX_CHARS` of `tools.ts`).
pub const MESSAGE_MAX_CHARS: usize = 50_000;
/// What a transcript read for evidence is given.
const EVIDENCE_READ_MS: u64 = 30_000;

const JUDGE_SYSTEM: &str = r#"You judge the work of several coding sessions against acceptance criteria, for the agent that started them.
Use only the evidence given: each session's state, the checks it ran (command, outcome and the end of its output, read from its transcript), its git diff against where it would land, a prediction of merging it, and its final answer.
Read the diff yourself. A criterion no hunk implements is "no" even when the final answer claims it. A change that removes or alters behaviour no criterion asked for is a regression: name it in reasons and lower the score. A predicted merge conflict counts against the session.
A claim that no check or diff supports counts as "unknown", not "yes". A failed check counts against the criterion it covers. A session that is still running cannot be the winner.
Answer with JSON only, no prose around it:
{"ranking":[{"session":"<id>","score":<0-100>,"criteria":[{"criterion":"<text>","met":"yes|partly|no|unknown","why":"<short evidence>"}],"reasons":"<one or two sentences>"}],"winner":"<id or null>","why":"<why it wins, or why none does>"}
Rank every session, best first. Pick a winner only if it meets every criterion at least partly and beats the others on the evidence."#;

/// What a compare reads from one session: its final answer, the checks it ran and its worktree's diff.
struct Evidence {
    id: String,
    text: String,
    facts: String,
    answer: Option<String>,
    checks: Vec<CheckRun>,
    mergeable: bool,
    checks_passed: bool,
    merge_ready: bool,
    /// The worktree's diff against where it lands, already cut by its git; "" without a worktree.
    diff: String,
    diff_omitted: f64,
}

impl AgentControl {
    // The request selects references for the brief. It never becomes a
    // server grant, a persisted preference or an instruction to start a server.
    pub(in crate::agentctl::service) async fn worker_mcp_bindings(
        &self,
        caller: &ControlTab,
        child: &ControlTab,
        requested: &[String],
    ) -> (Vec<String>, Vec<String>) {
        use capabilities::CapabilityStatus::{Deferred, NotAllowed, NotInstalled, Ready};
        if requested.is_empty() {
            return Default::default();
        }
        let (opener_mode, mode) = tokio::join!(
            capabilities::approval(self, caller),
            capabilities::approval(self, child)
        );
        if [opener_mode, mode].contains(&crate::agent::ApprovalMode::ReadOnly) {
            return (Vec::new(), vec!["MCP bindings [not_allowed]".into()]);
        }
        let control = self.clone();
        let (caller, child, requested) = (caller.clone(), child.clone(), requested.to_owned());
        let unavailable = || (Vec::new(), vec!["MCP bindings unavailable".to_string()]);
        tokio::task::spawn_blocking(move || {
            let state = control.host.state();
            if !capabilities::current(&state, &caller)
                || !capabilities::current(&state, &child)
                || !child.still_new_worker()
                || control.worker_revoked(&caller)
                || control.worker_revoked(&child)
            {
                return unavailable();
            }
            let (source, _) = capabilities::source(&control, &child);
            let (servers, child_ids) = capabilities::binding_servers(&source, &child, mode);
            let (opener, _) = capabilities::source(&control, &caller);
            let (available, opener_ids) =
                capabilities::binding_servers(&opener, &caller, opener_mode);
            let mut bound = Vec::new();
            let mut warnings = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for (index, name) in requested.iter().enumerate() {
                if !seen.insert(name) {
                    continue;
                }
                let server = servers.iter().find(|entry| entry.name == *name);
                let origin = available.iter().find(|entry| entry.name == *name);
                // Both the calling session and the destination must admit the
                // server. In particular a read-only opener may have no servers.
                let status = if [&opener, &source].iter().any(|source| {
                    source
                        .allowed
                        .as_ref()
                        .is_some_and(|allowed| !allowed.contains(name))
                }) {
                    &NotAllowed
                } else if let Some(entry) =
                    origin.filter(|entry| !matches!(entry.status, Ready | Deferred))
                {
                    &entry.status
                } else if origin.is_none() {
                    &NotInstalled
                } else {
                    server.map_or(&NotInstalled, |s| &s.status)
                };
                let status = if matches!(status, Ready | Deferred) {
                    if child_ids
                        .get(name)
                        .is_some_and(|id| Some(id) == opener_ids.get(name))
                    {
                        bound.push(name.clone());
                        continue;
                    }
                    &NotAllowed
                } else {
                    status
                };
                // Only the existing, masked projection can supply display names.
                let label =
                    server.map_or_else(|| format!("request #{}", index + 1), |s| s.name.clone());
                warnings.push(format!(
                    "MCP {label} [{}]",
                    json!(status)["code"].as_str().unwrap_or("unavailable")
                ));
            }
            (bound, warnings)
        })
        .await
        .unwrap_or_else(|_| unavailable())
    }
}

impl AgentControl {
    async fn comparison_worktree(&self, target: &Target) -> Option<WorktreeRef> {
        let (cwd, device) = match target {
            Target::Tab(tab) => {
                if let Some(binding) = &tab.worktree {
                    return Some(binding.reference());
                }
                if tab.hidden {
                    return None;
                }
                (&tab.cwd, tab.device.as_deref())
            }
            Target::Stored(row) if !row.hidden => (&row.cwd, row.device.as_deref()),
            Target::Stored(_) => return None,
        };
        self.host.linked_checkout(cwd, device).await
    }

    /// `#evidence`.
    async fn evidence(
        &self,
        caller: &ControlTab,
        target: &Target,
        worktree: Option<&WorktreeRef>,
        diff_chars: usize,
    ) -> R<Evidence> {
        let (open, stored): (Option<&ControlTab>, Option<&StoredSession>) = match target {
            Target::Tab(tab) => (Some(tab), None),
            Target::Stored(row) => (None, Some(row)),
        };
        match (open, stored) {
            (Some(tab), _) => self.refuse_hidden(tab, caller)?,
            (None, Some(row)) if row.hidden => {
                return fail("The user hid a session you asked to compare from other agents.");
            }
            _ => {}
        }
        let id = open.map_or_else(
            || stored.map(|row| row.id.clone()).unwrap_or_default(),
            |tab| tab.tab_id.clone(),
        );
        let name = match (open, stored) {
            (Some(tab), _) => label(tab),
            (None, Some(row)) => format!("\"{}\" (saved)", one_line(&stored_title(row), 80)),
            _ => String::new(),
        };
        let mut messages: Vec<AgentMessage> = Vec::new();
        let mut state = "saved, not open".to_owned();
        let answer: Option<String>;
        let mut settled = false;
        if let Some(tab) = open {
            let session = self.session_state(tab).await;
            state = self.state_line(&self.host.state(), tab, &session);
            settled = session.state.as_ref().is_some_and(|info| {
                !info.is_streaming
                    && !info.is_compacting
                    && info.is_settled != Some(false)
                    && info.agent_messages_pending != Some(true)
                    && info.queued_message_count.unwrap_or_default() == 0.0
            });
            answer = session.last.clone();
            if tab.status.is_up() {
                let page = self
                    .host
                    .command(
                        &tab.tab_id,
                        &json!({ "type": "get_transcript_page", "fromEnd": true, "limit": EVIDENCE_MESSAGES }),
                        Deadline::Ms(EVIDENCE_READ_MS),
                    )
                    .await
                    .ok()
                    .filter(|response| response.success)
                    .and_then(|response| response.data)
                    .and_then(|data| transcript_page(&data));
                messages = page.map(|page| page.messages).unwrap_or_default();
            }
        } else if let Some(row) = stored {
            messages = self.host.stored_messages(row).await?;
            answer = messages
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
                .and_then(|last| {
                    let text = content_text(last.content.as_ref());
                    let text = super::js::trim(&text);
                    (!text.is_empty()).then(|| text.to_owned())
                });
        } else {
            answer = None;
        }
        let checks = checks_run(auto::assignment_messages(&messages));
        let checks_passed = !checks.is_empty() && checks.iter().all(|check| check.passed);
        let check_line = if checks.is_empty() {
            "checks run: none seen in its transcript".to_owned()
        } else {
            format!(
                "checks run: {}",
                checks[checks.len().saturating_sub(8)..]
                    .iter()
                    .map(|check| format!(
                        "`{}` {}",
                        one_line(&check.command, 100),
                        if check.passed { "passed" } else { "FAILED" }
                    ))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        };
        let mut lines = vec![format!("- {id} {name}: {state}"), format!("  {check_line}")];
        let bound = open.is_some_and(|tab| tab.worktree.is_some());
        let device = open.and_then(|tab| tab.device.as_deref());
        let mut mergeable = false;
        let mut merge_ready = false;
        let mut diff = String::new();
        let mut diff_omitted = 0.0;
        match worktree {
            None => lines.push("  no worktree: no branch to diff".to_owned()),
            Some(worktree) => {
                let (facts, read) = tokio::join!(
                    self.host.branch_facts(worktree, device),
                    self.host.branch_evidence(worktree, diff_chars, device),
                );
                let facts = facts.map_err(|error| error_text(&error));
                let read = read.map_err(|error| error_text(&error));
                match &facts {
                    Err(reason) => lines.push(format!("  could not read its branch: {reason}")),
                    Ok(facts) => {
                        let added: f64 = facts.files.iter().map(|file| file.added as f64).sum();
                        let removed: f64 = facts.files.iter().map(|file| file.removed as f64).sum();
                        let shown = facts
                            .files
                            .iter()
                            .take(12)
                            .map(|file| {
                                format!(
                                    "{} +{} −{}",
                                    file.path,
                                    number(file.added as f64),
                                    number(file.removed as f64)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ");
                        let more = if facts.files.len() > 12 {
                            format!(", … {} more", facts.files.len() - 12)
                        } else {
                            String::new()
                        };
                        let to_merge = facts.has_merge_work();
                        let prediction = match &read {
                            Err(reason) => MergePrediction::Unknown {
                                reason: reason.clone(),
                            },
                            Ok(read) => read.merge.clone(),
                        };
                        if let Some(tab) = open.filter(|_| bound) {
                            let mut mem = self.mem();
                            match &prediction {
                                MergePrediction::Conflict { files } if to_merge => {
                                    mem.conflicts.insert(tab.tab_id.clone(), files.clone());
                                }
                                MergePrediction::Clean => {
                                    mem.conflicts.remove(&tab.tab_id);
                                }
                                _ => {}
                            }
                        }
                        let problem = merge_problem(worktree, facts).or_else(|| {
                            (to_merge && matches!(prediction, MergePrediction::Conflict { .. }))
                                .then(|| {
                                    format!(
                                        "merging would conflict; ask that session to merge {} into its branch and resolve the conflicts, then compare again.",
                                        facts.base_branch.as_deref().unwrap_or("undefined")
                                    )
                                })
                        });
                        mergeable = problem.is_none()
                            && open.is_some_and(|tab| bound && !tab.busy && !waits(tab));
                        // Unknown predictions and absent checks cannot recommend a merge.
                        merge_ready = mergeable
                            && checks_passed
                            && settled
                            && matches!(prediction, MergePrediction::Clean)
                            && open.is_some_and(|tab| {
                                tab.status == super::types::TabStatus::Ready
                                    && !tab.setup_pending
                                    && !tab.recovering()
                            });
                        lines.push(format!(
                            "  branch {} → {}: {} commit(s) ahead, {} file(s) changed (+{} −{}){}",
                            facts.branch,
                            facts.comparison_base().unwrap_or("(detached)"),
                            number(facts.commits_ahead as f64),
                            facts.files.len(),
                            added,
                            removed,
                            if facts.merged { ", already merged" } else { "" }
                        ));
                        if facts.commits_behind > 0 {
                            let target = facts.comparison_base().unwrap_or("the parent's HEAD");
                            lines.push(format!(
                                "  {} commit{} behind {target} (rebase or merge {target} before landing)",
                                number(facts.commits_behind as f64),
                                if facts.commits_behind == 1 { "" } else { "s" }
                            ));
                        }
                        lines.push(format!(
                            "  uncommitted {}, untracked {}{}",
                            number(facts.uncommitted as f64),
                            number(facts.untracked as f64),
                            if shown.is_empty() {
                                String::new()
                            } else {
                                format!("\n  files: {shown}{more}")
                            }
                        ));
                        if to_merge {
                            if bound
                                && facts.comparison_base.is_some()
                                && let Some(target) = &facts.base_branch
                            {
                                let count = facts.commits_to_merge.map_or_else(String::new, |n| {
                                    format!(" and would bring in {} commit(s)", number(n as f64))
                                });
                                lines.push(format!(
                                    "  momo_merge targets the parent checkout ({target}){count}."
                                ));
                            }
                            lines.push(format!(
                                "  {}",
                                prediction_line(&prediction, facts.base_branch.as_deref())
                            ));
                        }
                        lines.push(format!(
                            "  {}",
                            match problem {
                                Some(problem) => format!("cannot merge yet: {problem}"),
                                None if bound => "ready to merge with momo_merge".to_owned(),
                                None => "comparison only (no session worktree binding)".to_owned(),
                            }
                        ));
                    }
                }
                if let Ok(read) = read {
                    diff = read.diff;
                    diff_omitted = read.diff_omitted;
                }
            }
        }
        let facts = lines[1..].join("\n");
        lines.push(format!(
            "  final answer: {}",
            match answer.as_deref().filter(|answer| !answer.is_empty()) {
                Some(answer) => one_line(answer, 700),
                None => "(none yet)".to_owned(),
            }
        ));
        Ok(Evidence {
            id,
            text: lines.join("\n"),
            facts,
            answer,
            checks,
            mergeable,
            checks_passed,
            merge_ready,
            diff,
            diff_omitted,
        })
    }

    /// `momo_compare`: each session's evidence (final answer, checks from its transcript, worktree diff and merge
    /// prediction); with criteria, one judge request on the caller's omp (stock's advisor chain, then slow, a model
    /// of another family than the caller's when one has credentials) grades them and names a winner. A failed judge
    /// leaves the evidence with `Verdict: unavailable`. Runs no tests.
    pub async fn compare(
        &self,
        caller: &ControlTab,
        tabs: &[ControlTab],
        sessions: Option<Vec<String>>,
        criteria: Option<Vec<String>>,
    ) -> R<String> {
        let own = self.opened_by(&self.host.state(), &caller.tab_id, tabs);
        let targets: Vec<Target> = match &sessions {
            Some(ids) => join::all(
                ids.iter()
                    .map(|id| join::boxed(self.resolve_any(tabs, id, caller, "compare", None)))
                    .collect(),
            )
            .await
            .into_iter()
            .collect::<R<Vec<Target>>>()?,
            None => tabs
                .iter()
                .filter(|tab| own.contains(&tab.tab_id))
                .map(|tab| Target::Tab(Box::new(tab.clone())))
                .collect(),
        };
        let worktrees = join::all(
            targets
                .iter()
                .map(|target| join::boxed(self.comparison_worktree(target)))
                .collect(),
        )
        .await;
        let targets: Vec<_> = targets
            .into_iter()
            .zip(worktrees)
            .filter(|(_, tree)| sessions.is_some() || tree.is_some())
            .collect();
        if targets.is_empty() {
            return fail(
                "No worktree sessions to compare. Open sessions with worktree: true, or pass sessions.",
            );
        }
        let diff_chars = if criteria.is_some() {
            JUDGE_EVIDENCE_CHARS / targets.len()
        } else {
            0
        };
        let evidence = join::all(
            targets
                .iter()
                .map(|(target, tree)| {
                    join::boxed(self.evidence(caller, target, tree.as_ref(), diff_chars))
                })
                .collect(),
        )
        .await
        .into_iter()
        .collect::<R<Vec<Evidence>>>()?;
        if ptc::active() {
            // The visibility of a tab can change during evidence collection. Never forward
            // newly hidden content to the judge, even if its final projection would be withheld.
            for (target, _) in &targets {
                match target {
                    Target::Tab(tab) => self.host_shows(tab).await?,
                    Target::Stored(row) => self.stored_shows(row).await?,
                }
            }
            // Recheck all local identities after the last remote await.
            for (target, _) in &targets {
                if let Target::Tab(tab) = target {
                    ptc::check_target(self, caller, tab)?;
                }
            }
        }
        {
            let mut mem = self.mem();
            for (target, _) in &targets {
                if let Target::Tab(tab) = target {
                    mem.collected.insert(tab.tab_id.clone());
                }
            }
        }
        let blocks = evidence
            .iter()
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let (text, winner) = if let Some(criteria) = criteria {
            let (verdict, winner) = match self.judge(caller, &evidence, &criteria).await {
                Ok(reply) => reply,
                Err(error) => (
                    format!(
                        "Verdict: unavailable ({}). Judge the evidence below yourself or compare again.",
                        one_line(&error_text(&error), 400)
                    ),
                    None,
                ),
            };
            (format!("{verdict}\n\nEvidence:\n{blocks}"), winner)
        } else {
            (
                format!(
                    "{blocks}\nCompare runs no tests: ask each session to run them (momo_session_send) and read its answer. Pass criteria to have them judged."
                ),
                None,
            )
        };
        if ptc::active() {
            let rows = evidence.iter().map(|entry| {
                json!({
                    "id":entry.id,
                    "checksPassed":entry.checks_passed,
                    "mergeable":entry.mergeable, "mergeReady":entry.merge_ready,
                })
            });
            let merge_ready = evidence.iter().all(|entry| entry.merge_ready);
            super::sessions::emit_session_rows(
                rows,
                json!({"winner":winner,"mergeReady":merge_ready}),
            )?;
        }
        Ok(text)
    }

    /// `#judge`.
    async fn judge(
        &self,
        caller: &ControlTab,
        evidence: &[Evidence],
        criteria: &[String],
    ) -> R<(String, Option<String>)> {
        let per = JUDGE_EVIDENCE_CHARS / evidence.len();
        let session = |entry: &Evidence| -> String {
            let answer_room = 500.max((per as f64 * 0.2).floor() as usize);
            let answer = cut(entry.answer.as_deref().unwrap_or("(none)"), answer_room);
            let mut checks_left = (per as f64 * 0.15).floor() as usize;
            let mut checks: Vec<String> = Vec::new();
            let newest = &entry.checks[entry.checks.len().saturating_sub(JUDGE_CHECKS)..];
            for check in newest.iter().rev() {
                let block = format!(
                    "$ {} → {}\n{}",
                    one_line(&check.command, 200),
                    if check.passed { "passed" } else { "FAILED" },
                    check.tail
                );
                if len16(&block) > checks_left {
                    break;
                }
                checks_left -= len16(&block);
                checks.insert(0, block);
            }
            let used = len16(&entry.facts) + len16(&answer) + len16(&checks.join("\n")) + 200;
            let room = per.saturating_sub(used);
            let (bounded_text, bounded_omitted) = if len16(&entry.diff) > room {
                bound_diff(&entry.diff, room)
            } else {
                (entry.diff.clone(), 0)
            };
            let omitted = entry.diff_omitted + bounded_omitted as f64;
            let mut lines = vec![
                format!("<session id=\"{}\">", entry.id),
                entry.facts.clone(),
            ];
            if !checks.is_empty() {
                lines.push("check output (newest last):".to_owned());
                lines.extend(checks);
            }
            lines.push("final answer:".to_owned());
            lines.push(answer);
            if !bounded_text.is_empty() {
                lines.push(format!(
                    "diff{}:",
                    if omitted != 0.0 {
                        format!(" ({} characters left out)", number(omitted))
                    } else {
                        String::new()
                    }
                ));
                lines.push(bounded_text);
            } else if !entry.diff.is_empty() || omitted != 0.0 {
                lines.push(format!("diff: {} characters, none fit", number(omitted)));
            }
            lines.push("</session>".to_owned());
            lines.join("\n")
        };
        let mut user_lines = vec!["Acceptance criteria:".to_owned()];
        user_lines.extend(
            criteria
                .iter()
                .enumerate()
                .map(|(index, criterion)| format!("{}. {criterion}", index + 1)),
        );
        user_lines.push(String::new());
        user_lines.extend(evidence.iter().map(session));
        let response = self
            .host
            .command(
                &caller.tab_id,
                &json!({ "type": "agent_control_judge", "system": JUDGE_SYSTEM, "user": user_lines.join("\n") }),
                Deadline::Ms(self.tuning.judge_ms),
            )
            .await?;
        let data = response_data(&response, "Judging")?;
        let reply: Option<JudgeReply> = if data.is_null() {
            None
        } else {
            serde_json::from_value(data).ok()
        };
        let text = reply.as_ref().and_then(|reply| reply.text.as_deref());
        let cost = format!(
            "{}{}",
            judge_label(reply.as_ref()),
            match reply.as_ref().and_then(|reply| reply.usd) {
                Some(usd) => format!(", ${usd:.4}"),
                None => String::new(),
            }
        );
        let raw = text.unwrap_or("").trim();
        let Some(parsed) = parse_verdict(raw) else {
            return Ok((
                format!(
                    "Judge{cost} (its answer was not the expected JSON):\n{}",
                    cut(text.unwrap_or(""), 4000)
                ),
                None,
            ));
        };
        let known: std::collections::HashSet<&str> =
            evidence.iter().map(|entry| entry.id.as_str()).collect();
        let mut ranking: Vec<_> = parsed
            .ranking
            .iter()
            .filter(|row| known.contains(row.session.as_str()))
            .collect();
        ranking.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut lines = vec![format!("Verdict{cost}:")];
        for (index, row) in ranking.iter().enumerate() {
            lines.push(format!(
                "{}. {}: {}/100. {}",
                index + 1,
                row.session,
                number(row.score),
                one_line(&row.reasons, 400)
            ));
            for item in &row.criteria {
                lines.push(format!(
                    "   - {}: {}{}",
                    item.met,
                    one_line(&item.criterion, 120),
                    if item.why.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", one_line(&item.why, 200))
                    }
                ));
            }
        }
        // A judge's answer is untrusted. Only a member of this comparison can be named.
        let winner = parsed
            .winner
            .filter(|id| !id.is_empty() && known.contains(id.as_str()));
        lines.push(match winner.as_deref() {
            Some(winner) => {
                format!("Winner: {winner}. {}", one_line(&parsed.why, 500))
            }
            _ => format!(
                "No winner: {}",
                one_line(
                    if parsed.why.is_empty() {
                        "none meets the criteria"
                    } else {
                        &parsed.why
                    },
                    500
                )
            ),
        });
        // The display accepts a fenced verdict. Only a complete JSON object may
        // provide a reference for a later operation.
        let selected = winner.filter(|_| raw.starts_with('{') && raw.ends_with('}'));
        Ok((lines.join("\n"), selected))
    }

    /// `momo_merge` of `target`, resolved by `open` (`#merge`): a worktree session's branch into the parent
    /// checkout, one card unless the user turned it off.
    pub async fn merge(&self, caller: &ControlTab, target: &ControlTab) -> R<String> {
        let worktree = self.mergeable(caller, target)?;
        let facts = self
            .host
            .branch_facts(&worktree, target.device.as_deref())
            .await?;
        if let Some(problem) = merge_problem(&worktree, &facts) {
            return fail(problem);
        }
        ptc::check_write(self)?;
        ptc::check_target(self, caller, target)?;
        let state = self.host.state();
        if !state.manage_enabled {
            let caller_name = if caller.title.is_empty() {
                "—"
            } else {
                caller.title.as_str()
            };
            let target_name = if target.title.is_empty() {
                target.tab_id.as_str()
            } else {
                target.title.as_str()
            };
            let approved = self
                .host
                .confirm(
                    &caller.tab_id,
                    &state.text("mergeTitle", &[]),
                    &state.text(
                        "mergeMessage",
                        &[
                            ("caller", caller_name),
                            ("target", target_name),
                            ("branch", &worktree.branch),
                            ("base", facts.base_branch.as_deref().unwrap_or("")),
                            ("cwd", &worktree.base_cwd),
                        ],
                    ),
                )
                .await?;
            if !approved {
                ptc::emit(
                    json!({"session":target.tab_id, "status":"declined", "merged":false, "sha":null}),
                    OpStatus::Declined,
                );
                return Ok(format!(
                    "The user declined the merge of {}. Do not ask again unless they tell you to.",
                    worktree.branch
                ));
            }
        }
        self.run_merge(caller, target, &worktree).await
    }

    /// `#mergeable`.
    fn mergeable(&self, caller: &ControlTab, target: &ControlTab) -> R<WorktreeRef> {
        self.refuse_hidden(target, caller)?;
        let Some(worktree) = &target.worktree else {
            return fail(format!(
                "{} has no worktree branch to merge (open sessions with worktree: true).",
                label(target)
            ));
        };
        if target.busy || waits(target) {
            // The opener may end its turn to wait for it: the child's turn ending wakes it (#447).
            if self.host.state().parent_of(&target.tab_id) == Some(caller.tab_id.as_str()) {
                let dispatch = self.mailbox.current(&target.tab_id);
                let mut mem = self.mem();
                let owed = mem
                    .settle_owed
                    .entry(target.tab_id.clone())
                    .or_insert_with(|| SettleOwed {
                        opener: caller.tab_id.clone(),
                        dispatch: dispatch.clone(),
                        opener_run: caller.last_run.as_ref().and_then(|run| run.id),
                        refused: false,
                    });
                owed.opener = caller.tab_id.clone();
                owed.dispatch = dispatch;
                owed.refused = true;
            }
            return fail(format!(
                "{} is still working or waiting; collect its result first.",
                label(target)
            ));
        }
        Ok(worktree.reference())
    }

    /// `#runMerge`.
    async fn run_merge(
        &self,
        caller: &ControlTab,
        target: &ControlTab,
        worktree: &WorktreeRef,
    ) -> R<String> {
        if ptc::active() {
            ptc::check_target(self, caller, target)?;
            let state = self.host.state();
            let Some(live) = state.tabs.iter().find(|tab| tab.tab_id == target.tab_id) else {
                return fail("The session to merge is gone.");
            };
            if self.mergeable(caller, live)? != *worktree {
                return fail("The worktree to merge changed during confirmation.");
            }
        }
        ptc::writing(self)?;
        let outcome = self
            .host
            .merge_branch(worktree, &target.title, target.device.as_deref())
            .await
            .inspect_err(|error| {
                if error.unanswered() {
                    ptc::emit(json!({"status":"failed"}), OpStatus::Unknown);
                }
            })?;
        if ptc::active() {
            let (status, effect) = if !outcome.merged {
                let conflict = outcome.reason.as_deref() == Some("conflict")
                    || outcome.predicted
                    || !outcome.files.is_empty();
                (
                    OpStatus::Failed,
                    if conflict { "conflict" } else { "failed" },
                )
            } else if outcome.post_merge.as_ref().is_some_and(|hook| !hook.ok) {
                (OpStatus::CommittedWithWarning, "committed_with_warning")
            } else {
                (OpStatus::Succeeded, "merged")
            };
            ptc::emit(
                json!({"session":target.tab_id, "status":effect,"merged":outcome.merged,"sha":outcome.sha}),
                status,
            );
        }
        if !outcome.merged {
            if outcome.reason.as_deref() == Some("hook")
                && let Some(hook) = &outcome.hook
            {
                return fail(format!(
                    "Pre-merge hook {} in {}; the merge was not started. Output tail:\n{}\nLog: {}",
                    hook_failure(hook),
                    worktree.path,
                    hook.output_tail,
                    hook.log_path
                ));
            }
            self.mem()
                .conflicts
                .insert(target.tab_id.clone(), outcome.files.clone());
            let ask = format!(
                "Ask {} to merge the parent's branch into its own and resolve, then try again.",
                label(target)
            );
            let files = outcome.files.join(", ");
            return fail(if outcome.predicted {
                format!(
                    "Merging {} would conflict in {files} (predicted by git merge-tree): no merge was attempted and {} is unchanged. {ask}",
                    worktree.branch, worktree.base_cwd
                )
            } else {
                format!(
                    "Merge conflict in {files}: the merge was aborted and {} is unchanged. {ask}",
                    worktree.base_cwd
                )
            });
        }
        {
            let mut mem = self.mem();
            mem.conflicts.remove(&target.tab_id);
            mem.settle_owed.remove(&target.tab_id);
            let turn = target
                .close_turn
                .clone()
                .filter(|_| self.host.state().parent_of(&target.tab_id) == Some(&caller.tab_id));
            mem.reviewed.insert(target.tab_id.clone(), turn);
            mem.collected.insert(target.tab_id.clone());
        }
        if outcome.post_merge.as_ref().is_none_or(|hook| hook.ok) {
            self.skill_evidence(
                target,
                format!(
                    "merge:{}",
                    outcome.sha.as_deref().unwrap_or(&worktree.branch)
                ),
                true,
            )
            .await;
        }
        self.retire_worker(caller, &target.tab_id).await;
        let post = match &outcome.post_merge {
            Some(hook) => format!(
                " Post-merge hook {}; the merge stays. Output tail:\n{}\nLog: {}",
                hook_failure(hook),
                hook.output_tail,
                hook.log_path
            ),
            None => String::new(),
        };
        let remote = outcome
            .remote
            .as_ref()
            .map_or_else(String::new, |remote| format!(" {}", remote.message));
        Ok(format!(
            "Merged {} into {} ({}{}). Nothing was pushed.{remote}{post}",
            worktree.branch,
            worktree.base_cwd,
            outcome.sha.as_deref().unwrap_or(""),
            match outcome.summary.as_deref() {
                Some(summary) if !summary.is_empty() => format!(": {summary}"),
                _ => String::new(),
            }
        ))
    }
}
