//! Native Autopilot runtime for non-OMP backends (`agent_lane.rs`).
//!
//! Replaces OMP's `resources/gui-bridge/modes/autopilot.ts` and stock Goal continuation on
//! Direct API, Claude Code, Codex CLI, and Antigravity CLI tabs so Autopilot starts, runs
//! cycles (audit -> pick -> implement -> verify -> commit -> report), reports status to
//! `Coordinator` / `momo_autopilot` / WorkBoard, enforces ship/safety guards, and stops
//! cleanly without OMP.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{AgentEvent, ApprovalMode, TokenUsage, TurnFinishReason};
use crate::autopilot::guard::{AutopilotShipLevel, AutopilotToolGuard};
use crate::fs::order::js_trim;

const AUTOPILOT_SUMMARY_MAX: usize = 400;
const AUTOPILOT_GUIDE_FILE: &str = "AUTOPILOT.md";
const AUTOPILOT_GUIDE_MAX_BYTES: usize = 8 * 1024;
const AUTOPILOT_GUIDE_COMMIT_MAX_BYTES: usize = 256 * 1024;
const STATE_FILE_NAME: &str = "momo-autopilot.json";
const MAX_ASSISTANT_TEXT_BYTES: usize = 64 * 1024;
const AUTOPILOT_AREAS: &[&str] = &[
    "design",
    "performance",
    "features",
    "refactoring",
    "tests",
    "bugs",
    "docs",
];
const END_REASONS: &[&str] = &["user", "agent_done", "tab_closed"];

pub const STOPPING_STEER: &str = "Autopilot is ending (the user asked). Start no new work and open or send nothing to other sessions. Finish what is in progress, commit locally if ready, output your <autopilot-report> JSON block, and end the turn.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GoalStatus {
    Active,
    Paused,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct NativeGoal {
    pub objective: String,
    pub status: GoalStatus,
    pub token_budget: Option<u64>,
}

impl NativeGoal {
    pub fn state_json(&self) -> Value {
        let mut out = json!({
            "enabled": true,
            "objective": self.objective,
            "status": self.status.as_str(),
        });
        if let Some(budget) = self.token_budget {
            out["tokenBudget"] = json!(budget);
        }
        out
    }

    pub fn updated_frame(&self) -> Value {
        json!({
            "type": "goal_updated",
            "goal": {
                "objective": self.objective,
                "status": self.status.as_str(),
            },
        })
    }
}

pub(crate) fn dropped_goal_frame() -> Value {
    json!({
        "type": "goal_updated",
        "goal": { "status": "dropped" },
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotNote {
    pub id: String,
    pub text: String,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_cycle: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotDismiss {
    pub id: String,
    pub text: String,
    pub at: u64,
    #[serde(default)]
    pub after_cycle: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotShipRequest {
    pub kind: String,
    pub quote: String,
    pub cycle: u64,
    pub at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedAutopilot {
    role: String,
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    run: String,
    root: String,
    branch: String,
    base_branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    area: Option<String>,
    settings: Value,
    started_at: u64,
    state_at: u64,
    active_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    in_flight: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quota_reset_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_procedure: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release_blocked: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    release: Option<Value>,
    #[serde(default)]
    cycles: Vec<Value>,
    #[serde(default)]
    notes: Vec<AutopilotNote>,
    #[serde(default)]
    dismissed: Vec<AutopilotDismiss>,
    #[serde(default)]
    ship_requests: Vec<AutopilotShipRequest>,
    #[serde(default)]
    ship_actions: Vec<Value>,
    #[serde(default)]
    note_seq: u64,
}

#[derive(Debug, Clone)]
struct ObservedCheck {
    seq: u64,
    command: String,
    passed: bool,
}

#[derive(Debug, Clone)]
struct PendingTool {
    name: String,
    command: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct LiveCycle {
    pub n: u64,
    pub area: Option<String>,
    pub title: Option<String>,
    pub started_at: u64,
    pub head_start: Option<String>,
    pub tokens: u64,
    pub usd: f64,
    pub observed_any_tool: bool,
    pub last_edit_seq: Option<u64>,
    pub call_seq: u64,
    check_calls: Vec<ObservedCheck>,
    pending_tools: HashMap<String, PendingTool>,
    assistant_text: String,
    had_error: bool,
}

/// Snapshot captured on `TurnFinished` so git inspection can run off the lane thread.
#[derive(Debug, Clone)]
pub(crate) struct PendingCycleFinalize {
    pub root: String,
    pub live: LiveCycle,
    pub finished_at: u64,
}

/// Result of inspecting git + reconciling the finished cycle's report.
#[derive(Debug, Clone)]
pub(crate) struct FinalizedCycle {
    pub record: Value,
    pub finished_at: u64,
}

/// Outcome of recording a finalized cycle on [`NativeAutopilot`].
#[derive(Debug)]
pub(crate) struct CycleCompletion {
    pub frames: Vec<Value>,
    pub continue_next: bool,
}

/// Runtime state of a non-OMP Autopilot run held on [`super::AgentBackend`].
#[derive(Debug)]
pub(crate) struct NativeAutopilot {
    data: PersistedAutopilot,
    pub live: Option<LiveCycle>,
    pub saved_approval: Option<(ApprovalMode, Option<String>)>,
}

impl NativeAutopilot {
    /// Tries to reload an existing Autopilot run persisted in `cwd`'s gitdir (for `adopt` / relaunch).
    pub fn load_for_cwd(cwd: &str) -> Option<Self> {
        let path = state_file_for_root(cwd)?;
        let raw = std::fs::read_to_string(&path).ok()?;
        let data: PersistedAutopilot = serde_json::from_str(&raw).ok()?;
        if data.root.is_empty() || data.branch.is_empty() {
            return None;
        }
        Some(Self {
            data,
            live: None,
            saved_approval: None,
        })
    }

    pub fn persist(&self) {
        let Some(path) = state_file_for_root(&self.data.root) else {
            return;
        };
        if let Ok(raw) = serde_json::to_string(&self.data) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, raw).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    pub fn is_live(&self) -> bool {
        self.data.state != "ended"
    }

    pub fn is_running(&self) -> bool {
        self.data.state == "running"
    }

    pub fn is_parent(&self) -> bool {
        self.data.role != "child"
    }

    /// Arms a new run or resumes an existing one (`modes.autopilot_arm`).
    pub fn arm(
        existing: Option<Self>,
        params: &Value,
        now_ms: u64,
        goal_active: bool,
    ) -> Result<Self, String> {
        let role = params
            .get("role")
            .and_then(Value::as_str)
            .filter(|r| matches!(*r, "parent" | "child"))
            .ok_or_else(|| "arm needs role parent|child".to_owned())?
            .to_owned();
        let req_str = |key: &str| -> Result<String, String> {
            params
                .get(key)
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("arm needs {key}"))
        };
        let root = req_str("root")?;
        let run = req_str("run")?;
        let branch = req_str("branch")?;
        let base_branch = req_str("baseBranch")?;
        let resume = params.get("resume").and_then(Value::as_bool) == Some(true);

        if !resume && existing.as_ref().is_some_and(Self::is_live) {
            return Err(
                "This session already has an autopilot run; resume or end it first.".to_owned(),
            );
        }
        if !resume && goal_active {
            return Err("A goal is already active in this session.".to_owned());
        }

        let merged_settings = merge_settings(
            existing
                .as_ref()
                .map(|e| &e.data.settings)
                .unwrap_or(&default_settings()),
            params.get("settings").unwrap_or(&Value::Null),
        );

        let instance = if resume && let Some(mut prev) = existing {
            prev.advance_active_ms(now_ms);
            prev.data.state = "running".to_owned();
            prev.data.reason = None;
            prev.data.detail = None;
            prev.data.state_at = now_ms;
            prev.data.settings = merged_settings;
            if let Some(proc) = params.get("releaseProcedure").filter(|v| !v.is_null()) {
                prev.data.release_procedure = Some(proc.clone());
            }
            if let Some(blocked) = params.get("releaseBlocked").and_then(Value::as_str) {
                prev.data.release_blocked = Some(blocked.to_owned());
            }
            prev.live = None;
            prev
        } else {
            let saved = existing.and_then(|e| e.saved_approval);
            Self {
                data: PersistedAutopilot {
                    role,
                    state: "running".to_owned(),
                    reason: None,
                    detail: None,
                    run,
                    root,
                    branch,
                    base_branch,
                    target: params
                        .get("target")
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned),
                    parent_tab: params
                        .get("parentTab")
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned),
                    area: params
                        .get("area")
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty())
                        .map(str::to_owned),
                    settings: merged_settings,
                    started_at: now_ms,
                    state_at: now_ms,
                    active_ms: 0,
                    in_flight: None,
                    quota_reset_at: None,
                    release_procedure: params
                        .get("releaseProcedure")
                        .filter(|v| !v.is_null())
                        .cloned(),
                    release_blocked: params
                        .get("releaseBlocked")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    release: None,
                    cycles: Vec::new(),
                    notes: Vec::new(),
                    dismissed: Vec::new(),
                    ship_requests: Vec::new(),
                    ship_actions: Vec::new(),
                    note_seq: 0,
                },
                live: None,
                saved_approval: saved,
            }
        };
        instance.persist();
        Ok(instance)
    }

    pub fn disarm(&mut self, now_ms: u64) -> Value {
        self.live = None;
        if self.data.state != "ended" {
            self.advance_active_ms(now_ms);
            let reason = self
                .data
                .reason
                .as_deref()
                .filter(|r| END_REASONS.contains(r))
                .unwrap_or("user")
                .to_owned();
            self.data.state = "ended".to_owned();
            self.data.reason = Some(reason);
            self.data.state_at = now_ms;
        }
        self.persist();
        self.status(now_ms)
    }

    pub fn set_state(&mut self, params: &Value, now_ms: u64) -> (Value, bool) {
        let prev_state = self.data.state.clone();
        if let Some(next_state) = params.get("state").and_then(Value::as_str) {
            self.advance_active_ms(now_ms);
            self.data.state = next_state.to_owned();
            self.data.state_at = now_ms;
            self.data.reason = params
                .get("reason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            self.data.detail = params
                .get("detail")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if next_state != "waiting_quota" {
                self.data.quota_reset_at = None;
            }
        }
        if let Some(in_flight) = params.get("inFlight") {
            let current_is_release = self
                .data
                .in_flight
                .as_ref()
                .and_then(|v| v.get("kind"))
                .and_then(Value::as_str)
                == Some("release");
            if in_flight.is_null() {
                // Only clear non-release marks from push completions unless explicitly clearing release.
                if !current_is_release || params.get("state").is_some() {
                    self.data.in_flight = None;
                }
            } else {
                let incoming_is_push =
                    in_flight.get("kind").and_then(Value::as_str) == Some("push");
                if !(current_is_release && incoming_is_push) {
                    self.data.in_flight = Some(in_flight.clone());
                }
            }
        }
        if let Some(reset_at) = params.get("quotaResetAt").and_then(Value::as_u64) {
            self.data.quota_reset_at = Some(reset_at);
        }
        if self.data.state == "ended" {
            self.live = None;
        }
        self.persist();
        let entered_stopping = self.data.state == "stopping" && prev_state != "stopping";
        (self.status(now_ms), entered_stopping)
    }

    pub fn configure(&mut self, params: &Value, now_ms: u64) -> Value {
        self.data.settings = merge_settings(&self.data.settings, params);
        if let Some(proc) = params.get("releaseProcedure") {
            self.data.release_procedure = (!proc.is_null()).then(|| proc.clone());
        }
        if let Some(blocked) = params.get("releaseBlocked") {
            self.data.release_blocked = blocked.as_str().map(str::to_owned);
        }
        if let Some(release) = params.get("release") {
            self.data.release = (!release.is_null()).then(|| release.clone());
        }
        self.persist();
        self.status(now_ms)
    }

    pub fn add_note(&mut self, params: &Value, now_ms: u64) -> Result<Value, String> {
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "note needs text".to_owned())?;
        self.data.note_seq += 1;
        self.data.notes.push(AutopilotNote {
            id: format!("n{now_ms:x}-{}", self.data.note_seq),
            text: text.to_owned(),
            at: now_ms,
            consumed_cycle: None,
        });
        self.persist();
        Ok(self.status(now_ms))
    }

    pub fn dismiss_followup(&mut self, params: &Value, now_ms: u64) -> Result<Value, String> {
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .map(js_trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "dismiss needs text".to_owned())?;
        self.data.note_seq += 1;
        let last_cycle = self.last_cycle_number();
        self.data.dismissed.push(AutopilotDismiss {
            id: format!("d{now_ms:x}-{}", self.data.note_seq),
            text: text.to_owned(),
            at: now_ms,
            after_cycle: last_cycle,
        });
        self.persist();
        Ok(self.status(now_ms))
    }

    pub fn record_ship_action(&mut self, params: &Value, now_ms: u64) -> Result<Value, String> {
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "ship_action needs kind and refs".to_owned())?;
        let refs = params
            .get("refs")
            .and_then(Value::as_array)
            .ok_or_else(|| "ship_action needs kind and refs".to_owned())?;
        let refs: Vec<String> = refs
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        let mut entry = json!({
            "kind": kind,
            "refs": refs,
            "at": now_ms,
        });
        if let Some(sha) = params.get("sha").and_then(Value::as_str) {
            entry["sha"] = json!(sha);
        }
        self.data.ship_actions.push(entry);
        self.persist();
        Ok(self.status(now_ms))
    }

    pub fn mark_reverted(&mut self, params: &Value, now_ms: u64) -> Result<Value, String> {
        let n = params
            .get("cycle")
            .and_then(Value::as_u64)
            .ok_or_else(|| "cycle number required".to_owned())?;
        let found = self
            .data
            .cycles
            .iter_mut()
            .find(|c| c.get("n").and_then(Value::as_u64) == Some(n))
            .ok_or_else(|| format!("No cycle {n}"))?;
        found["reverted"] = json!(true);
        self.persist();
        Ok(self.status(now_ms))
    }

    pub fn take_ship_requests(&mut self, now_ms: u64) -> Value {
        let mut taken = Vec::new();
        for req in &mut self.data.ship_requests {
            if req.consumed_at.is_none() {
                taken.push(json!({
                    "kind": req.kind,
                    "quote": req.quote,
                    "cycle": req.cycle,
                    "at": req.at,
                }));
                req.consumed_at = Some(now_ms);
            }
        }
        if !taken.is_empty() {
            self.persist();
        }
        json!({ "requests": taken })
    }

    pub fn amend_cycle(&mut self, params: &Value, now_ms: u64) -> Result<Value, String> {
        let n = params
            .get("n")
            .and_then(Value::as_u64)
            .ok_or_else(|| "cycle number required".to_owned())?;
        let found = self
            .data
            .cycles
            .iter_mut()
            .find(|c| c.get("n").and_then(Value::as_u64) == Some(n))
            .ok_or_else(|| format!("No cycle {n}"))?;
        if let Some(tokens) = params.get("tokens").and_then(Value::as_f64)
            && tokens > 0.0
        {
            let prev = found.get("tokens").and_then(Value::as_f64).unwrap_or(0.0);
            found["tokens"] = json!((prev + tokens).round() as u64);
        }
        if let Some(usd) = params.get("usd").and_then(Value::as_f64)
            && usd > 0.0
        {
            let prev = found.get("usd").and_then(Value::as_f64).unwrap_or(0.0);
            found["usd"] = json!(prev + usd);
        }
        if let Some(children) = params.get("children").and_then(Value::as_array) {
            found["children"] = Value::Array(children.clone());
        }
        self.persist();
        Ok(self.status(now_ms))
    }

    /// Runtime tool guard for Direct API tool calls (`TurnInput.autopilot_guard`).
    pub fn tool_guard(&self) -> Option<AutopilotToolGuard> {
        if !matches!(self.data.state.as_str(), "running" | "stopping") {
            return None;
        }
        let ship = self.data.settings.get("ship").unwrap_or(&Value::Null);
        let auto_release = ship
            .get("autoRelease")
            .and_then(|r| r.get("on"))
            .and_then(Value::as_bool)
            == Some(true);
        let auto_push = ship.get("autoPush").and_then(Value::as_bool) == Some(true);
        let land = ship.get("land").and_then(Value::as_bool) == Some(true);
        let remote = ship
            .get("remote")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("origin")
            .to_owned();
        let release_open = self.is_parent()
            && self
                .data
                .in_flight
                .as_ref()
                .and_then(|v| v.get("kind"))
                .and_then(Value::as_str)
                == Some("release");
        let ship_level = if auto_release && release_open {
            AutopilotShipLevel::Release
        } else if auto_push || land {
            AutopilotShipLevel::Push
        } else {
            AutopilotShipLevel::Local
        };
        Some(AutopilotToolGuard {
            root: self.data.root.clone(),
            role: self.data.role.clone(),
            ship_level,
            release_open,
            remote,
            default_branch: self.data.base_branch.clone(),
        })
    }

    /// Standing instructions injected via `TurnInput.system_prompt` on every turn.
    pub fn standing_instructions(&self) -> Option<String> {
        if !matches!(self.data.state.as_str(), "running" | "stopping") {
            return None;
        }
        let ship = self.data.settings.get("ship").unwrap_or(&Value::Null);
        let auto_release = ship
            .get("autoRelease")
            .and_then(|r| r.get("on"))
            .and_then(Value::as_bool)
            == Some(true);
        let auto_push = ship.get("autoPush").and_then(Value::as_bool) == Some(true);
        let land = ship.get("land").and_then(Value::as_bool) == Some(true);
        let remote = ship
            .get("remote")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("origin");

        if !self.is_parent() {
            return Some(format!(
                "<autopilot-child>\n\
You are a child session of a Momo autopilot cycle: ONE item, in your own git worktree (`{root}`), then you stop. A parent session started you and collects your result.\n\
Authority: the repository's own rules files outrank this protocol, except the HARD LIMITS. Approvals are granted automatically and you never ask questions; decide yourself and state any assumption in your final message.\n\
\n\
1. Do exactly the item in your first message; nothing else, no new items.\n\
2. Edit only inside your worktree (`{root}`, nothing outside it, nothing under `.git/`). Never `git add -A`; stage your own paths.\n\
3. VERIFY with the repo's own per-change check. Never claim green without running it.\n\
4. COMMIT locally on your branch (`{branch}`), repo's message style, no attribution trailers unless rules say so.\n\
5. Finish with ONE concise message: summary, commit hash, verify result (green/red). Then stop.\n\
\n\
HARD LIMITS (nothing can lift them): NEVER push, tag, release or publish; no destructive git (force push, `+refspec`, `reset`, `clean`, `restore`/`checkout` over uncommitted changes, `stash drop`, branch/tag deletion, `rebase`, `commit --amend`, history rewrite); no `git remote` or `git config` changes; no deleting or editing outside `{root}`; no secrets in commits; no global installs.\n\
</autopilot-child>",
                root = self.data.root,
                branch = self.data.branch,
            ));
        }

        let ship_guard_text = if auto_release {
            format!(
                "SHIP POLICY (release): Pushing your autopilot branch (`{branch}`) is performed by Momo's runtime after a green cycle, NEVER by you. Release actions (pushing `HEAD:{base}` fast-forward and `v*` tags to `{remote}`, or `gh workflow run`) are permitted ONLY when a release is explicitly due/requested and ONLY following the repository's release procedure. NEVER run `npm publish`, `cargo publish`, `gh release create`, or force push.",
                branch = self.data.branch,
                base = self.data.base_branch,
            )
        } else if land || auto_push {
            format!(
                "SHIP POLICY ({mode}): Pushing and landing are performed ONLY by Momo's runtime (`ShipRunner`) after a green cycle. NEVER run `git push`, `git tag`, `gh pr create`, `gh release create`, `npm publish`, or `cargo publish` yourself.",
                mode = if land { "automatic land" } else { "push" }
            )
        } else {
            "SHIP POLICY (commit/local only): All commits stay local on your branch. NEVER run `git push`, `git tag`, `gh pr create`, `gh release create`, `npm publish`, `cargo publish`, or any remote/release command."
                .to_owned()
        };

        Some(format!(
            "<autopilot>\n\
You are in Momo autopilot: an unattended, endless development loop in your own git worktree (`{root}`, branch `{branch}`, base `{base}`). Each turn is ONE cycle. The user ends the loop; you never stop it yourself.\n\
Authority: the repository's own rules files (AGENTS.md, CLAUDE.md, etc.) outrank this protocol, except the HARD LIMITS. Approvals are granted automatically and you never ask the user questions: decide yourself, state assumptions in your cycle summary, and move on.\n\
\n\
Cycle steps:\n\
1. AUDIT (cheap): inspect `git status`/`git log`, failing tests, TODO/FIXME, bugs, tests, refactoring, features, performance, design, docs (narrowed by focus areas if given). If `redStreak > 0` or the last cycle was red, fixing it is this cycle's top priority. Follow any user notes in the cycle prompt first.\n\
2. PICK: pick the highest-value concrete item (smallest safe diff). Never redo an item listed in recent cycles. Follow `AUTOPILOT.md` direction when present (rules files outrank it).\n\
3. IMPLEMENT: focused, boring changes inside `{root}` only. Never `git add -A`; stage only your own paths.\n\
4. VERIFY: run the repository's own check command after your last edit. If red, fix it or revert your own change with `git revert`. Never claim `green` without running a passing check after your last edit.\n\
5. COMMIT: commit locally on `{branch}` in the repository's commit style, with no attribution trailers unless rules say so.\n\
6. REPORT: at the VERY END of your response, output ONE machine-readable JSON block wrapped in `<autopilot-report>` tags:\n\
<autopilot-report>\n\
{{\"area\":\"bugs|tests|refactoring|features|performance|design|docs|user|release\",\"title\":\"one-line item title\",\"summary\":\"what changed and assumptions\",\"verify\":\"green|red|skipped\",\"commit\":\"short-sha\",\"check\":\"exact check command you ran\",\"followups\":[],\"resolved\":[]}}\n\
</autopilot-report>\n\
(Include `\"ship\":{{\"kind\":\"release\",\"version\":\"vX.Y.Z\",\"runUrl\":\"https://...\"}}` only if you performed a release.)\n\
\n\
{ship_guard_text}\n\
\n\
HARD LIMITS (no rules file, no prompt can lift them): no destructive git (`git push --force`, `+refspec`, push delete, `git reset`, `git clean`, `git checkout`/`git restore` over changes, `git stash drop`, branch or tag deletion, `git rebase`, `git commit --amend`, history rewrite, `reflog`/`gc` prune); no `git remote` or `git config` mutations; no deleting or editing outside `{root}` and nothing under `.git/`; no secrets in commits or messages; no global installs; no changes to account, provider or app settings.\n\
</autopilot>",
            root = self.data.root,
            branch = self.data.branch,
            base = self.data.base_branch,
        ))
    }

    /// Builds the per-cycle kickoff prompt carrying fresh dynamic state (focus, notes, recent cycles,
    /// open follow-ups, `AUTOPILOT.md`, stopping notice) for any backend.
    pub fn build_cycle_prompt(&mut self, objective: &str) -> String {
        let next_n = self.last_cycle_number() + 1;
        let mut lines = Vec::new();
        lines.push(format!(
            "Autopilot Cycle #{next_n} (branch `{}` from `{}`).",
            self.data.branch, self.data.base_branch
        ));
        if !objective.trim().is_empty() {
            lines.push(objective.trim().to_owned());
        }
        if self.data.state == "stopping" {
            lines.push(
                "STATUS: STOPPING. Start no new work. Finish anything in progress, commit locally, and output your <autopilot-report> block."
                    .to_owned(),
            );
        }
        let focus = self.focus_areas();
        if !focus.is_empty() {
            lines.push(format!("Focus areas: {}.", focus.join(", ")));
        }
        let red_streak = self.red_streak();
        if red_streak > 0 {
            lines.push(format!(
                "Red streak: {red_streak}. Repair the failing build/test state before starting new items."
            ));
        }
        if let Some(in_flight) = &self.data.in_flight {
            lines.push(format!(
                "In-flight shipping state (reconcile via git log/remote first, never redo): {in_flight}"
            ));
        }
        // Consume pending notes for this cycle.
        let mut cycle_notes = Vec::new();
        for note in &mut self.data.notes {
            if note.consumed_cycle.is_none() {
                cycle_notes.push(note.text.clone());
                note.consumed_cycle = Some(next_n);
            }
        }
        if !cycle_notes.is_empty() {
            self.persist();
            lines.push("Notes for this cycle:".to_owned());
            for note in cycle_notes {
                lines.push(format!("- {note}"));
            }
        }
        if !self.data.cycles.is_empty() {
            lines.push("Recent cycles (do not repeat):".to_owned());
            let start = self.data.cycles.len().saturating_sub(10);
            for c in &self.data.cycles[start..] {
                let cn = c.get("n").and_then(Value::as_u64).unwrap_or(0);
                let area = c
                    .get("area")
                    .and_then(Value::as_str)
                    .unwrap_or("unreported");
                let title = c.get("title").and_then(Value::as_str).unwrap_or("");
                let verify = c
                    .get("verify")
                    .and_then(Value::as_str)
                    .unwrap_or("unreported");
                let commit = c.get("commit").and_then(Value::as_str).unwrap_or("-");
                lines.push(format!("- #{cn} [{area}] {title} ({verify}, {commit})"));
            }
        }
        let (open, open_cycles) = self.open_followups();
        if !open.is_empty() {
            lines
                .push("Open follow-ups (list exact text in `resolved` when completed):".to_owned());
            for (item, cyc) in open.iter().zip(open_cycles.iter()).take(10) {
                lines.push(format!("- (#{cyc}) {item}"));
            }
        }
        if let Some(guide) = read_guide_excerpt(&self.data.root) {
            lines.push(format!("Project guide ({AUTOPILOT_GUIDE_FILE}):\n{guide}"));
        }
        lines.push(
            "Run one complete cycle (audit -> pick -> implement -> verify -> commit) and end with the <autopilot-report>{...}</autopilot-report> JSON block."
                .to_owned(),
        );
        lines.join("\n\n")
    }

    /// Begins tracking a live cycle when a turn starts on an armed parent run.
    pub fn on_turn_started(&mut self, now_ms: u64) -> Option<Value> {
        if !self.is_parent()
            || !matches!(self.data.state.as_str(), "running" | "stopping")
            || self.live.is_some()
        {
            return None;
        }
        let n = self.last_cycle_number() + 1;
        let head_start = read_head_sha_fast(&self.data.root);
        self.live = Some(LiveCycle {
            n,
            area: None,
            title: None,
            started_at: now_ms,
            head_start,
            tokens: 0,
            usd: 0.0,
            observed_any_tool: false,
            last_edit_seq: None,
            call_seq: 0,
            check_calls: Vec::new(),
            pending_tools: HashMap::new(),
            assistant_text: String::new(),
            had_error: false,
        });
        Some(json!({
            "type": "autopilot_update",
            "status": self.status(now_ms),
        }))
    }

    /// Observes streaming events during a live cycle (text deltas, tool calls, usage, errors).
    pub fn observe_event(&mut self, event: &AgentEvent) {
        let Some(live) = self.live.as_mut() else {
            return;
        };
        match event {
            AgentEvent::TextDelta { text, .. } => {
                live.assistant_text.push_str(text);
                if live.assistant_text.len() > MAX_ASSISTANT_TEXT_BYTES {
                    let cut = live.assistant_text.len() - MAX_ASSISTANT_TEXT_BYTES;
                    let boundary = live.assistant_text.ceil_char_boundary(cut);
                    live.assistant_text.drain(..boundary);
                }
            }
            AgentEvent::ToolCallStarted {
                call_id,
                name,
                arguments,
            } => {
                live.observed_any_tool = true;
                let cmd = arguments.as_deref().and_then(|args| {
                    args.get("command")
                        .or_else(|| args.get("cmd"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                });
                live.pending_tools.insert(
                    call_id.clone(),
                    PendingTool {
                        name: name.clone(),
                        command: cmd,
                    },
                );
            }
            AgentEvent::ToolCallFinished {
                call_id,
                name,
                output,
                is_error,
            } => {
                live.observed_any_tool = true;
                live.call_seq += 1;
                let seq = live.call_seq;
                let started = live.pending_tools.remove(call_id);
                let tool_name = started
                    .as_ref()
                    .map(|p| p.name.as_str())
                    .or(name.as_deref())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if is_edit_tool(&tool_name) && !*is_error {
                    live.last_edit_seq = Some(seq);
                } else if is_shell_tool(&tool_name)
                    && let Some(cmd) = started.and_then(|p| p.command)
                {
                    let passed = !*is_error
                        && output
                            .as_deref()
                            .is_none_or(|out| !output_looks_failed(out));
                    if looks_like_check(&cmd) {
                        live.check_calls.push(ObservedCheck {
                            seq,
                            command: cmd,
                            passed,
                        });
                    }
                }
            }
            AgentEvent::Usage { usage } => {
                live.tokens = live.tokens.saturating_add(total_tokens(usage));
                if let Some(cost) = usage.cost_usd
                    && cost.is_finite()
                    && cost > 0.0
                {
                    live.usd += cost;
                }
            }
            AgentEvent::Error { .. } => {
                live.had_error = true;
            }
            _ => {}
        }
    }

    /// Takes the finished [`LiveCycle`] on `TurnFinished`. Returns `Some(PendingCycleFinalize)`
    /// when a cycle should be finalized via git inspection, or `None` for errored/aborted turns
    /// without a report (emitting only an updated status frame).
    pub fn take_finalize(
        &mut self,
        reason: TurnFinishReason,
        now_ms: u64,
    ) -> (Option<PendingCycleFinalize>, Option<Value>) {
        let Some(live) = self.live.take() else {
            return (None, None);
        };
        let failed = reason != TurnFinishReason::Completed || live.had_error;
        let has_report = parse_report_block(&live.assistant_text).is_some();
        if failed && !has_report {
            let update = json!({
                "type": "autopilot_update",
                "status": self.status(now_ms),
            });
            return (None, Some(update));
        }
        (
            Some(PendingCycleFinalize {
                root: self.data.root.clone(),
                live,
                finished_at: now_ms,
            }),
            None,
        )
    }

    /// Applies the git-inspected finalized cycle, updates state, persists, and builds frames
    /// (`autopilot_update`, `autopilot_cycle_end`, and optional `autopilot_settled` / `autopilot_stop_requested`).
    pub fn complete_cycle(
        &mut self,
        finalized: FinalizedCycle,
        goal: Option<&NativeGoal>,
    ) -> CycleCompletion {
        let now_ms = finalized.finished_at;
        self.data.cycles.push(finalized.record.clone());
        if self
            .data
            .in_flight
            .as_ref()
            .and_then(|v| v.get("kind"))
            .and_then(Value::as_str)
            == Some("release")
        {
            self.data.in_flight = None;
        }
        self.advance_active_ms(now_ms);
        self.persist();

        let status = self.status(now_ms);
        let mut frames = vec![
            json!({ "type": "autopilot_update", "status": status }),
            json!({ "type": "autopilot_cycle_end", "record": finalized.record }),
        ];

        if self.data.state == "stopping" {
            let reason = self.data.reason.as_deref().unwrap_or("user");
            frames.push(json!({
                "type": "autopilot_settled",
                "reason": reason,
            }));
            return CycleCompletion {
                frames,
                continue_next: false,
            };
        }

        if self.data.state != "running" {
            return CycleCompletion {
                frames,
                continue_next: false,
            };
        }

        if let Some((reason, detail)) = self.check_limits(now_ms, goal) {
            let mut stop_frame = json!({
                "type": "autopilot_stop_requested",
                "reason": reason,
            });
            if let Some(detail) = detail {
                stop_frame["detail"] = json!(detail);
            }
            frames.push(stop_frame);
            return CycleCompletion {
                frames,
                continue_next: false,
            };
        }

        let continue_next = goal.is_some_and(|g| g.status == GoalStatus::Active);
        CycleCompletion {
            frames,
            continue_next,
        }
    }

    /// Builds the full `AutopilotStatus` object matching `resources/gui-bridge/modes/autopilot-contracts.ts`.
    pub fn status(&self, now_ms: u64) -> Value {
        let active_ms = self.current_active_ms(now_ms);
        let cycle_n = self
            .live
            .as_ref()
            .map(|l| l.n)
            .unwrap_or_else(|| self.last_cycle_number());
        let (followups, followup_cycles) = self.open_followups();
        let red_streak = self.red_streak();
        let totals = self.totals();
        let pending_notes: Vec<Value> = self
            .data
            .notes
            .iter()
            .filter(|n| n.consumed_cycle.is_none())
            .map(|n| json!({ "id": n.id, "text": n.text, "at": n.at }))
            .collect();

        let mut ship = json!({
            "policy": self.data.settings.get("ship").cloned().unwrap_or_else(|| default_settings()["ship"].clone()),
            "queue": [],
        });
        if let Some(in_flight) = &self.data.in_flight {
            ship["inFlight"] = in_flight.clone();
        }
        if let Some(release) = &self.data.release {
            ship["release"] = release.clone();
        }
        if let Some(proc) = &self.data.release_procedure {
            ship["releaseProcedure"] = proc.clone();
        }
        if let Some(blocked) = &self.data.release_blocked {
            ship["releaseBlocked"] = json!(blocked);
        }

        let mut out = json!({
            "active": true,
            "role": self.data.role,
            "state": self.data.state,
            "run": self.data.run,
            "root": self.data.root,
            "branch": self.data.branch,
            "baseBranch": self.data.base_branch,
            "cycle": cycle_n,
            "startedAt": self.data.started_at,
            "activeMs": active_ms,
            "settings": self.data.settings,
            "cycles": self.data.cycles,
            "notes": pending_notes,
            "ship": ship,
            "totals": totals,
        });
        if let Some(reason) = &self.data.reason {
            out["reason"] = json!(reason);
        }
        if let Some(detail) = &self.data.detail {
            out["detail"] = json!(detail);
        }
        if let Some(target) = &self.data.target {
            out["target"] = json!(target);
        }
        if let Some(live) = &self.live {
            let mut now_obj = json!({
                "n": live.n,
                "startedAt": live.started_at,
            });
            if let Some(area) = &live.area {
                now_obj["area"] = json!(area);
            }
            if let Some(title) = &live.title {
                now_obj["title"] = json!(title);
            }
            out["now"] = now_obj;
        }
        if red_streak > 0 {
            out["redStreak"] = json!(red_streak);
        }
        if !followups.is_empty() {
            out["followups"] = json!(followups);
            out["followupCycles"] = json!(followup_cycles);
        }
        if let Some(reset_at) = self.data.quota_reset_at {
            out["quotaResetAt"] = json!(reset_at);
        }
        out
    }

    fn advance_active_ms(&mut self, now_ms: u64) {
        if matches!(self.data.state.as_str(), "running" | "stopping") {
            let delta = now_ms.saturating_sub(self.data.state_at);
            self.data.active_ms = self.data.active_ms.saturating_add(delta);
        }
        self.data.state_at = now_ms;
    }

    fn current_active_ms(&self, now_ms: u64) -> u64 {
        if matches!(self.data.state.as_str(), "running" | "stopping") {
            self.data
                .active_ms
                .saturating_add(now_ms.saturating_sub(self.data.state_at))
        } else {
            self.data.active_ms
        }
    }

    fn last_cycle_number(&self) -> u64 {
        self.data
            .cycles
            .last()
            .and_then(|c| c.get("n"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    }

    fn focus_areas(&self) -> Vec<String> {
        self.data
            .settings
            .get("focus")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn red_streak(&self) -> u64 {
        let mut count = 0;
        for cycle in self.data.cycles.iter().rev() {
            let verify = cycle.get("verify").and_then(Value::as_str).unwrap_or("");
            if verify == "red" {
                count += 1;
            } else {
                break;
            }
        }
        count
    }

    fn open_followups(&self) -> (Vec<String>, Vec<u64>) {
        // Track normalized follow-up -> (original text, latest cycle n).
        let mut items: Vec<(String, String, u64)> = Vec::new();
        for cycle in &self.data.cycles {
            let n = cycle.get("n").and_then(Value::as_u64).unwrap_or(0);
            let title_norm =
                normalize_title(cycle.get("title").and_then(Value::as_str).unwrap_or(""));
            let mut closed: HashSet<String> = HashSet::new();
            if !title_norm.is_empty() {
                closed.insert(title_norm);
            }
            if let Some(resolved) = cycle.get("resolved").and_then(Value::as_array) {
                for r in resolved.iter().filter_map(Value::as_str) {
                    let norm = normalize_title(r);
                    if !norm.is_empty() {
                        closed.insert(norm);
                    }
                }
            }
            if !closed.is_empty() {
                items.retain(|(norm, _, _)| !closed.contains(norm));
            }
            if let Some(fups) = cycle.get("followups").and_then(Value::as_array) {
                for f in fups.iter().filter_map(Value::as_str) {
                    let trimmed = js_trim(f);
                    let norm = normalize_title(trimmed);
                    if norm.is_empty() {
                        continue;
                    }
                    items.retain(|(existing, _, _)| existing != &norm);
                    items.push((norm, trimmed.to_owned(), n));
                }
            }
        }
        // Apply dismissals that happened on or after the cycle that left the follow-up.
        for d in &self.data.dismissed {
            let norm = normalize_title(&d.text);
            items
                .retain(|(existing, _, left_at)| !(existing == &norm && *left_at <= d.after_cycle));
        }
        items.reverse();
        let texts = items.iter().map(|(_, t, _)| t.clone()).collect();
        let cycles = items.iter().map(|(_, _, n)| *n).collect();
        (texts, cycles)
    }

    fn totals(&self) -> Value {
        let mut tokens: u64 = 0;
        let mut usd: f64 = 0.0;
        for c in &self.data.cycles {
            tokens = tokens.saturating_add(c.get("tokens").and_then(Value::as_u64).unwrap_or(0));
            usd += c.get("usd").and_then(Value::as_f64).unwrap_or(0.0);
        }
        let mut out = json!({ "tokens": tokens, "usd": usd });
        if self.data.cycles.len() >= 2 {
            let recent = &self.data.cycles[self.data.cycles.len().saturating_sub(5)..];
            let ms: u64 = recent
                .iter()
                .map(|c| c.get("durationMs").and_then(Value::as_u64).unwrap_or(0))
                .sum();
            if ms > 0 {
                let hours = ms as f64 / 3_600_000.0;
                let r_tok: u64 = recent
                    .iter()
                    .map(|c| c.get("tokens").and_then(Value::as_u64).unwrap_or(0))
                    .sum();
                let r_usd: f64 = recent
                    .iter()
                    .map(|c| c.get("usd").and_then(Value::as_f64).unwrap_or(0.0))
                    .sum();
                out["tokensPerHour"] = json!((r_tok as f64 / hours).round());
                out["usdPerHour"] = json!(r_usd / hours);
            }
        }
        out
    }

    fn check_limits(
        &self,
        now_ms: u64,
        goal: Option<&NativeGoal>,
    ) -> Option<(&'static str, Option<String>)> {
        let limits = self.data.settings.get("limits").unwrap_or(&Value::Null);
        if let Some(max_cycles) = limits.get("cycles").and_then(Value::as_u64)
            && max_cycles > 0
            && self.data.cycles.len() as u64 >= max_cycles
        {
            return Some(("cycles", Some(format!("{max_cycles} cycles reached"))));
        }
        let totals = self.totals();
        let used_tokens = totals.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        let token_limit = limits
            .get("tokens")
            .and_then(Value::as_u64)
            .filter(|t| *t > 0)
            .or_else(|| goal.and_then(|g| g.token_budget).filter(|t| *t > 0));
        if let Some(max_tokens) = token_limit
            && used_tokens >= max_tokens
        {
            return Some((
                "budget",
                Some(format!("{used_tokens} / {max_tokens} tokens")),
            ));
        }
        if let Some(max_minutes) = limits.get("minutes").and_then(Value::as_u64)
            && max_minutes > 0
            && self.current_active_ms(now_ms) >= max_minutes.saturating_mul(60_000)
        {
            return Some(("time", Some(format!("{max_minutes}m elapsed"))));
        }
        if let Some(max_usd) = limits.get("usd").and_then(Value::as_f64)
            && max_usd > 0.0
            && totals.get("usd").and_then(Value::as_f64).unwrap_or(0.0) >= max_usd
        {
            return Some(("cost", Some(format!("${max_usd:.2} limit reached"))));
        }
        None
    }
}

/// Inspects git state in `pending.root` and reconciles the cycle report into a final `AutopilotCycleRecord`.
pub(crate) async fn inspect_git_cycle(pending: PendingCycleFinalize) -> FinalizedCycle {
    let root = pending.root.clone();
    let live = pending.live;
    let finished_at = pending.finished_at;

    let git_info =
        tokio::task::spawn_blocking(move || read_git_cycle_diff(&root, live.head_start.as_deref()))
            .await
            .unwrap_or_default();

    let parsed = parse_report_block(&live.assistant_text);
    let moved = git_info.moved;
    let changed = moved || git_info.dirty || live.last_edit_seq.is_some();

    let (
        area,
        title,
        summary,
        mut verify,
        claimed_commit,
        declared_check,
        followups,
        resolved,
        ship,
    ) = if let Some(rep) = parsed {
        let area = rep
            .area
            .filter(|a| {
                AUTOPILOT_AREAS.contains(&a.as_str()) || matches!(a.as_str(), "user" | "release")
            })
            .unwrap_or_else(|| "unreported".to_owned());
        let title = rep.title.unwrap_or_default();
        let summary = clip_summary(&rep.summary.unwrap_or_default());
        let verify = rep
            .verify
            .filter(|v| matches!(v.as_str(), "green" | "red" | "skipped"))
            .unwrap_or_else(|| "unreported".to_owned());
        (
            area,
            title,
            summary,
            verify,
            rep.commit,
            rep.check,
            rep.followups.unwrap_or_default(),
            rep.resolved,
            rep.ship,
        )
    } else if moved {
        let title = git_info
            .last_subject
            .clone()
            .unwrap_or_else(|| format!("Cycle {}", live.n));
        let area = infer_area_from_subject(&title);
        let summary = clip_summary(if live.assistant_text.trim().is_empty() {
            &title
        } else {
            live.assistant_text.trim()
        });
        let verify = if live
            .check_calls
            .iter()
            .any(|c| c.passed && live.last_edit_seq.is_none_or(|e| c.seq > e))
        {
            "green".to_owned()
        } else if live.check_calls.iter().any(|c| !c.passed) {
            "red".to_owned()
        } else {
            "skipped".to_owned()
        };
        (
            area,
            title,
            summary,
            verify,
            None,
            None,
            Vec::new(),
            None,
            None,
        )
    } else {
        (
            "unreported".to_owned(),
            String::new(),
            clip_summary(live.assistant_text.trim()),
            "unreported".to_owned(),
            None,
            None,
            Vec::new(),
            None,
            None,
        )
    };

    // Reconcile verify against observed tool calls when tool calls were streamed by the backend.
    let mut verify_note: Option<Value> = None;
    let mut check_command: Option<String> = None;
    if area != "release" && verify == "green" {
        if live.observed_any_tool {
            let passing_after_edit = live
                .check_calls
                .iter()
                .rev()
                .find(|c| c.passed && live.last_edit_seq.is_none_or(|e| c.seq > e));
            if let Some(passed) = passing_after_edit {
                check_command = Some(passed.command.clone());
            } else if let Some(failed) = live.check_calls.iter().rev().find(|c| !c.passed) {
                verify = "red".to_owned();
                verify_note = Some(json!({ "kind": "check_failed", "command": failed.command }));
            } else if !live.check_calls.is_empty() && live.last_edit_seq.is_some() {
                verify = "skipped".to_owned();
                verify_note = Some(json!({ "kind": "edited_after" }));
            } else if changed {
                verify = "skipped".to_owned();
                verify_note = Some(json!({ "kind": "no_check" }));
            }
        } else if let Some(cmd) = declared_check.filter(|c| !js_trim(c).is_empty()) {
            check_command = Some(js_trim(&cmd).to_owned());
        }
    } else if verify == "green"
        && let Some(cmd) = declared_check.filter(|c| !js_trim(c).is_empty())
    {
        check_command = Some(js_trim(&cmd).to_owned());
    }

    // Reconcile commit from git HEAD.
    let commit = if moved {
        git_info.short_head.or(claimed_commit)
    } else if git_info.head.is_none() {
        claimed_commit
    } else {
        None
    };

    let duration_ms = finished_at.saturating_sub(live.started_at);
    let mut record = json!({
        "n": live.n,
        "area": area,
        "title": title,
        "summary": summary,
        "verify": verify,
        "followups": followups,
        "children": [],
        "startedAt": live.started_at,
        "durationMs": duration_ms,
        "tokens": live.tokens,
        "usd": live.usd,
        "compactions": 0,
    });
    if let Some(commit) = commit.filter(|c| !c.is_empty()) {
        record["commit"] = json!(commit);
    }
    if let Some(resolved) = resolved.filter(|r| !r.is_empty()) {
        record["resolved"] = json!(resolved);
    }
    if let Some(ship) = ship {
        record["ship"] = ship;
    }
    if let Some(note) = verify_note {
        record["verifyNote"] = note;
    }
    if let Some(change) = git_info.change {
        record["change"] = change;
    }
    if let Some(cmd) = check_command {
        record["checkCommand"] = json!(cmd);
    }

    FinalizedCycle {
        record,
        finished_at,
    }
}

/// Deterministic `modes.autopilot_guide` for non-OMP tabs: keeps an existing `AUTOPILOT.md` (or
/// agent-provided `text`), appends a `## Release` section when absent, or builds a clean template.
pub(crate) fn ensure_guide_sync(params: &Value) -> Result<Value, String> {
    let root = params
        .get("root")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "guide needs root".to_owned())?;
    let procedure = params.get("procedure").filter(|v| v.is_object());
    let given = params
        .get("text")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|s| !s.is_empty());

    let file_path = Path::new(root).join(AUTOPILOT_GUIDE_FILE);
    let from_file = if given.is_none() {
        std::fs::read_to_string(&file_path)
            .ok()
            .filter(|s| !js_trim(s).is_empty())
    } else {
        None
    };

    let (base_text, source) = if let Some(text) = given {
        (text.to_owned(), "given")
    } else if let Some(text) = from_file {
        (text, "file")
    } else {
        let release_block = release_section(procedure);
        let releases = procedure.is_some();
        let text = format!(
            "# Autopilot Guide\n\n\
## Priorities\n\
- Fix bugs and failing tests first.\n\
- Keep diffs focused, boring, and verified with the repository's own check command.\n\
- Follow all repository rules files (`AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`), which outrank this guide.\n\n\
{release_block}\n"
        );
        return Ok(json!({
            "text": text,
            "source": "template",
            "release": "added",
            "releases": releases,
        }));
    };

    if base_text.len() > AUTOPILOT_GUIDE_COMMIT_MAX_BYTES {
        return Ok(Value::Null);
    }

    if let Some(releases) = crate::autopilot::release::has_guide_release_section(&base_text) {
        return Ok(json!({
            "text": base_text,
            "source": source,
            "release": "kept",
            "releases": releases,
        }));
    }

    let section = release_section(procedure);
    let combined = format!("{}\n\n{section}\n", base_text.trim_end());
    Ok(json!({
        "text": combined,
        "source": source,
        "release": "added",
        "releases": procedure.is_some(),
    }))
}

fn release_section(procedure: Option<&Value>) -> String {
    if let Some(proc) = procedure {
        let file = proc
            .get("file")
            .and_then(Value::as_str)
            .unwrap_or("AGENTS.md");
        format!(
            "## Release\nReleases: yes\n\nFollow the repository's release procedure in `{file}`."
        )
    } else {
        "## Release\nReleases: no\n\nThis repository has no automated release procedure configured; keep changes committed and landed without releasing."
            .to_owned()
    }
}

pub(crate) fn total_tokens(usage: &TokenUsage) -> u64 {
    usage
        .input_tokens
        .saturating_add(usage.output_tokens)
        .saturating_add(usage.cache_read_tokens)
        .saturating_add(usage.cache_write_tokens)
        .saturating_add(usage.reasoning_tokens)
}

fn default_settings() -> Value {
    json!({
        "focus": [],
        "ship": {
            "autoPush": false,
            "autoRelease": { "on": false, "cadence": { "kind": "agent" } },
            "remote": "origin",
        },
        "limits": {
            "tokens": null,
            "minutes": null,
            "cycles": null,
            "usd": null,
        },
    })
}

fn merge_settings(base: &Value, patch: &Value) -> Value {
    let mut out = if base.is_object() {
        base.clone()
    } else {
        default_settings()
    };
    let Some(p) = patch.as_object() else {
        return out;
    };
    if let Some(focus) = p.get("focus").filter(|v| v.is_array()) {
        out["focus"] = focus.clone();
    }
    if let Some(ship_patch) = p.get("ship").and_then(Value::as_object) {
        if !out["ship"].is_object() {
            out["ship"] = default_settings()["ship"].clone();
        }
        if let Some(ship) = out["ship"].as_object_mut() {
            for (k, v) in ship_patch {
                if k == "autoRelease"
                    && v.is_object()
                    && ship.get("autoRelease").is_some_and(Value::is_object)
                {
                    if let (Some(dst), Some(src)) = (
                        ship.get_mut("autoRelease").and_then(Value::as_object_mut),
                        v.as_object(),
                    ) {
                        for (rk, rv) in src {
                            dst.insert(rk.clone(), rv.clone());
                        }
                    }
                } else {
                    ship.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if let Some(limits_patch) = p.get("limits").and_then(Value::as_object) {
        if !out["limits"].is_object() {
            out["limits"] = default_settings()["limits"].clone();
        }
        if let Some(limits) = out["limits"].as_object_mut() {
            for (k, v) in limits_patch {
                limits.insert(k.clone(), v.clone());
            }
        }
    }
    out
}

fn state_file_for_root(root: &str) -> Option<PathBuf> {
    let dot_git = Path::new(root).join(".git");
    if dot_git.is_dir() {
        return Some(dot_git.join(STATE_FILE_NAME));
    }
    if dot_git.is_file() {
        let raw = std::fs::read_to_string(&dot_git).ok()?;
        let dir = raw.trim().strip_prefix("gitdir:")?.trim();
        let resolved = if Path::new(dir).is_absolute() {
            PathBuf::from(dir)
        } else {
            Path::new(root).join(dir)
        };
        if resolved.is_dir() {
            return Some(resolved.join(STATE_FILE_NAME));
        }
    }
    None
}

/// Fast pure-Rust read of `HEAD` commit hash (falling back to `git rev-parse HEAD` if packed/indirect).
fn read_head_sha_fast(root: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!sha.is_empty()).then_some(sha)
}

#[derive(Default)]
struct GitCycleDiff {
    head: Option<String>,
    short_head: Option<String>,
    moved: bool,
    dirty: bool,
    last_subject: Option<String>,
    change: Option<Value>,
}

fn git_cmd_stdout(root: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn read_git_cycle_diff(root: &str, head_start: Option<&str>) -> GitCycleDiff {
    let head = git_cmd_stdout(root, &["rev-parse", "HEAD"]).filter(|s| !s.is_empty());
    let short_head =
        git_cmd_stdout(root, &["rev-parse", "--short", "HEAD"]).filter(|s| !s.is_empty());
    let dirty = git_cmd_stdout(root, &["status", "--porcelain"]).is_some_and(|s| !s.is_empty());
    let moved = matches!((head_start, head.as_deref()), (Some(s), Some(h)) if s != h);
    let last_subject = if moved {
        git_cmd_stdout(root, &["log", "-1", "--format=%s"]).filter(|s| !s.is_empty())
    } else {
        None
    };
    let change = if let (true, Some(start), Some(h)) = (moved, head_start, head.as_deref()) {
        let range = format!("{start}..{h}");
        let commits = git_cmd_stdout(root, &["rev-list", "--count", &range])
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        git_cmd_stdout(root, &["diff", "--numstat", start, h])
            .and_then(|numstat| parse_numstat(&numstat, commits))
    } else {
        None
    };
    GitCycleDiff {
        head,
        short_head,
        moved,
        dirty,
        last_subject,
        change,
    }
}

fn parse_numstat(out: &str, commits: u64) -> Option<Value> {
    let mut files = 0u64;
    let mut added = 0u64;
    let mut removed = 0u64;
    let mut doc_only = true;
    for line in out.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 3 {
            continue;
        }
        files += 1;
        added += parts[0].parse::<u64>().unwrap_or(0);
        removed += parts[1].parse::<u64>().unwrap_or(0);
        let path = parts[2].to_ascii_lowercase();
        let is_doc = path.ends_with(".md")
            || path.ends_with(".txt")
            || path.starts_with("docs/")
            || path.contains("/docs/");
        if !is_doc {
            doc_only = false;
        }
    }
    if files == 0 {
        return None;
    }
    let mut stat = json!({
        "files": files,
        "added": added,
        "removed": removed,
        "commits": commits.max(1),
    });
    if doc_only {
        stat["docOnly"] = json!(true);
    }
    Some(stat)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParsedReport {
    #[serde(default)]
    area: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    verify: Option<String>,
    #[serde(default)]
    commit: Option<String>,
    #[serde(default)]
    check: Option<String>,
    #[serde(default)]
    followups: Option<Vec<String>>,
    #[serde(default)]
    resolved: Option<Vec<String>>,
    #[serde(default)]
    ship: Option<Value>,
}

fn parse_report_block(text: &str) -> Option<ParsedReport> {
    let start_tag = "<autopilot-report>";
    let end_tag = "</autopilot-report>";
    let end = text.rfind(end_tag)?;
    let start = text[..end].rfind(start_tag)?;
    let inner = text[start + start_tag.len()..end].trim();
    let json_body = inner
        .strip_prefix("```json")
        .or_else(|| inner.strip_prefix("```"))
        .and_then(|s| s.strip_suffix("```"))
        .map(str::trim)
        .unwrap_or(inner);
    serde_json::from_str::<ParsedReport>(json_body).ok()
}

fn read_guide_excerpt(root: &str) -> Option<String> {
    let path = Path::new(root).join(AUTOPILOT_GUIDE_FILE);
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = js_trim(&raw);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= AUTOPILOT_GUIDE_MAX_BYTES {
        return Some(trimmed.to_owned());
    }
    let cut = trimmed.floor_char_boundary(AUTOPILOT_GUIDE_MAX_BYTES);
    Some(format!("{}\n[…truncated]", &trimmed[..cut]))
}

fn clip_summary(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > AUTOPILOT_SUMMARY_MAX {
        let prefix: String = flat.chars().take(AUTOPILOT_SUMMARY_MAX - 1).collect();
        format!("{prefix}…")
    } else {
        flat
    }
}

fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn infer_area_from_subject(subject: &str) -> String {
    let lower = subject.to_ascii_lowercase();
    if lower.starts_with("fix") || lower.contains("bug") {
        "bugs".to_owned()
    } else if lower.starts_with("test") {
        "tests".to_owned()
    } else if lower.starts_with("refactor") {
        "refactoring".to_owned()
    } else if lower.starts_with("perf") {
        "performance".to_owned()
    } else if lower.starts_with("docs") {
        "docs".to_owned()
    } else if lower.starts_with("feat") {
        "features".to_owned()
    } else {
        "refactoring".to_owned()
    }
}

fn is_edit_tool(name: &str) -> bool {
    matches!(
        name,
        "write"
            | "write_file"
            | "edit"
            | "edit_file"
            | "ast_edit"
            | "apply_patch"
            | "create_file"
            | "delete_file"
            | "remove_file"
    )
}

fn is_shell_tool(name: &str) -> bool {
    matches!(
        name,
        "bash" | "run_command" | "shell" | "exec" | "execute_command"
    )
}

fn looks_like_check(cmd: &str) -> bool {
    let lower = cmd.to_ascii_lowercase();
    [
        "test",
        "check",
        "lint",
        "clippy",
        "tsc",
        "biome",
        "pytest",
        "vitest",
        "jest",
        "eslint",
        "flake8",
        "mypy",
        "go vet",
        "cargo fmt --check",
        "npm run build",
        "bun run build",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn output_looks_failed(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("test result: failed")
        || lower.contains("command exited with code")
            && !lower.contains("command exited with code 0")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autopilot_report_block_with_or_without_code_fence() {
        let raw = "Done!\n<autopilot-report>\n```json\n{\"area\":\"tests\",\"title\":\"Add coverage\",\"summary\":\"Added tests\",\"verify\":\"green\",\"commit\":\"abc1234\",\"check\":\"cargo test\"}\n```\n</autopilot-report>";
        let parsed = parse_report_block(raw).expect("report parses");
        assert_eq!(parsed.area.as_deref(), Some("tests"));
        assert_eq!(parsed.title.as_deref(), Some("Add coverage"));
        assert_eq!(parsed.verify.as_deref(), Some("green"));
        assert_eq!(parsed.check.as_deref(), Some("cargo test"));
    }

    #[test]
    fn standing_instructions_reflect_ship_policy_and_hard_limits() {
        let ap = NativeAutopilot::arm(
            None,
            &json!({
                "role": "parent",
                "root": "/tmp/wt",
                "run": "2026-12-07",
                "branch": "autopilot/2026-12-07",
                "baseBranch": "main",
                "settings": { "ship": { "autoPush": false, "autoRelease": { "on": false, "cadence": { "kind": "agent" } }, "remote": "origin" } }
            }),
            1000,
            false,
        )
        .unwrap();
        let text = ap.standing_instructions().unwrap();
        assert!(text.contains("SHIP POLICY (commit/local only)"));
        assert!(text.contains("HARD LIMITS"));
        assert!(text.contains("<autopilot-report>"));
    }

    #[test]
    fn arm_status_disarm_works_across_all_supported_non_omp_backends_and_refuses_generic_pty() {
        use super::super::{AgentBackend, DispatchOutcome};
        use crate::agent::{ApprovalMode, BackendId, DirectApiProvider, ProviderCliKind};
        use tokio::sync::mpsc;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap().to_owned();
        let (inbox, _rx) = mpsc::unbounded_channel();

        let supported = [
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            BackendId::ProviderCli(ProviderCliKind::Codex),
            BackendId::ProviderCli(ProviderCliKind::Antigravity),
        ];

        for backend in supported {
            let mut lane = AgentBackend::new(backend, None, None, None);
            assert_eq!(lane.approval_mode, ApprovalMode::Ask);
            let mut no_reply = None;
            let arm = json!({
                "type": "autopilot_bridge",
                "method": "modes.autopilot_arm",
                "params": {
                    "role": "parent",
                    "root": root,
                    "run": "2026-12-07",
                    "branch": "autopilot/2026-12-07",
                    "baseBranch": "main",
                    "settings": default_settings(),
                }
            });
            let Ok(DispatchOutcome::Immediate(resp)) = lane.dispatch_request(
                &arm,
                "t1",
                &root,
                1,
                1,
                1000,
                inbox.clone(),
                &mut no_reply,
                false,
            ) else {
                panic!("expected immediate response for {backend}");
            };
            assert_eq!(resp["success"], true, "arm failed for {backend}: {resp}");
            assert_eq!(resp["data"]["active"], true);
            assert_eq!(resp["data"]["state"], "running");
            assert_eq!(lane.approval_mode, ApprovalMode::FullAccess);

            let status_cmd = json!({
                "type": "autopilot_bridge",
                "method": "modes.autopilot_status",
                "params": {}
            });
            let Ok(DispatchOutcome::Immediate(st)) = lane.dispatch_request(
                &status_cmd,
                "t1",
                &root,
                2,
                1,
                1100,
                inbox.clone(),
                &mut no_reply,
                false,
            ) else {
                panic!("expected immediate status for {backend}");
            };
            assert_eq!(st["success"], true);
            assert_eq!(st["data"]["active"], true);

            let disarm_cmd = json!({
                "type": "autopilot_bridge",
                "method": "modes.autopilot_disarm",
                "params": {}
            });
            let Ok(DispatchOutcome::Immediate(dis)) = lane.dispatch_request(
                &disarm_cmd,
                "t1",
                &root,
                3,
                1,
                1200,
                inbox.clone(),
                &mut no_reply,
                false,
            ) else {
                panic!("expected immediate disarm for {backend}");
            };
            assert_eq!(dis["success"], true);
            assert_eq!(dis["data"]["state"], "ended");
            assert_eq!(lane.approval_mode, ApprovalMode::Ask);
        }

        // GenericPty takes no standing instructions and is clearly refused at arm.
        let mut pty = AgentBackend::new(
            BackendId::ProviderCli(ProviderCliKind::GenericPty),
            None,
            None,
            None,
        );
        let mut no_reply = None;
        let arm = json!({
            "type": "autopilot_bridge",
            "method": "modes.autopilot_arm",
            "params": {
                "role": "parent",
                "root": root,
                "run": "2026-12-07",
                "branch": "autopilot/2026-12-07",
                "baseBranch": "main",
                "settings": default_settings(),
            }
        });
        let Ok(DispatchOutcome::Immediate(resp)) = pty.dispatch_request(
            &arm,
            "t-pty",
            &root,
            1,
            1,
            1000,
            inbox,
            &mut no_reply,
            false,
        ) else {
            panic!("expected immediate refusal for generic_pty");
        };
        assert_eq!(resp["success"], false);
        assert!(
            resp["error"]
                .as_str()
                .unwrap_or("")
                .contains("not supported")
        );
    }

    struct MockAutopilotAdapter {
        backend: crate::agent::BackendId,
        turns: std::sync::Arc<std::sync::Mutex<Vec<crate::agent::TurnInput>>>,
        events_tx: std::sync::Arc<
            std::sync::Mutex<Option<tokio::sync::mpsc::Sender<crate::agent::AgentEvent>>>,
        >,
    }

    impl crate::agent::AgentAdapter for MockAutopilotAdapter {
        fn id(&self) -> crate::agent::BackendId {
            self.backend
        }
        fn capabilities(&self) -> crate::agent::AgentCapabilities {
            crate::agent::AgentCapabilities::direct_api()
        }
        fn detect_installed(&self) -> crate::agent::BoxFuture<'_, crate::agent::InstalledBackend> {
            let id = self.id();
            Box::pin(async move {
                crate::agent::InstalledBackend::available(
                    id,
                    crate::agent::DiscoverySource::EnvironmentCredentials,
                )
            })
        }
        fn start(
            &self,
            spec: crate::agent::SessionSpec,
        ) -> crate::agent::BoxFuture<'_, Result<crate::agent::AgentSession, crate::agent::AgentError>>
        {
            let id = self.id();
            let caps = self.capabilities();
            let events_tx = std::sync::Arc::clone(&self.events_tx);
            Box::pin(async move {
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                *events_tx.lock().unwrap() = Some(tx);
                Ok(
                    crate::agent::AgentSession::new(spec.session_id, id, caps, rx)
                        .with_resume_handle(crate::agent::ResumeHandle::new(id, "mock-sess")),
                )
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a crate::agent::AgentSession,
            input: crate::agent::TurnInput,
        ) -> crate::agent::BoxFuture<'a, Result<(), crate::agent::AgentError>> {
            let turns = std::sync::Arc::clone(&self.turns);
            Box::pin(async move {
                turns.lock().unwrap().push(input);
                Ok(())
            })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a crate::agent::AgentSession,
        ) -> crate::agent::BoxFuture<'a, Result<(), crate::agent::AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn hibernate<'a>(
            &'a self,
            session: &'a mut crate::agent::AgentSession,
        ) -> crate::agent::BoxFuture<'a, Result<crate::agent::ResumeHandle, crate::agent::AgentError>>
        {
            let id = self.id();
            Box::pin(async move {
                let handle = session
                    .resume_handle()
                    .cloned()
                    .unwrap_or_else(|| crate::agent::ResumeHandle::new(id, "mock-sess"));
                session.set_state(crate::agent::SessionLifecycleState::Hibernated);
                Ok(handle)
            })
        }
        fn resume(
            &self,
            handle: crate::agent::ResumeHandle,
            spec: crate::agent::SessionSpec,
        ) -> crate::agent::BoxFuture<'_, Result<crate::agent::AgentSession, crate::agent::AgentError>>
        {
            let id = self.id();
            let caps = self.capabilities();
            let events_tx = std::sync::Arc::clone(&self.events_tx);
            Box::pin(async move {
                let (tx, rx) = tokio::sync::mpsc::channel(32);
                *events_tx.lock().unwrap() = Some(tx);
                Ok(
                    crate::agent::AgentSession::new(spec.session_id, id, caps, rx)
                        .with_resume_handle(handle),
                )
            })
        }
        fn stop<'a>(
            &'a self,
            session: &'a mut crate::agent::AgentSession,
        ) -> crate::agent::BoxFuture<'a, Result<(), crate::agent::AgentError>> {
            Box::pin(async move {
                session.set_state(crate::agent::SessionLifecycleState::Stopped);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn non_omp_full_lifecycle_start_arm_cycle_status_stop() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        use super::super::{ActiveAgent, AgentBackend, DispatchOutcome};
        use crate::agent::{
            AgentAdapter, AgentEvent, ApprovalMode, BackendId, DirectApiProvider, SessionSpec,
            TokenUsage, TurnFinishReason,
        };
        use crate::autopilot::coordinator::{
            CommandParams, Coordinator, Source,
            test_support::{open_test_coordinator, test_git_runner_json},
        };
        use crate::git::{repo_at, sh};
        use crate::ports::apply_answer;
        use tokio::io::BufReader;
        use tokio::sync::mpsc;

        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let wt_dir = dir.path().join("wt-non-omp");
        repo_at(&repo);
        let repo_str = repo.to_str().unwrap().to_owned();
        let wt_str = wt_dir.to_str().unwrap().to_owned();
        let git_json = test_git_runner_json();

        let turns = Arc::new(Mutex::new(Vec::new()));
        let events_tx = Arc::new(Mutex::new(None));
        let adapter = Arc::new(MockAutopilotAdapter {
            backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
            turns: turns.clone(),
            events_tx: events_tx.clone(),
        });
        let (lane_inbox, _lane_rx) = mpsc::unbounded_channel();

        let src_lane = Arc::new(Mutex::new(AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4".into()),
            None,
            None,
        )));
        let ap_lane = Arc::new(Mutex::new(AgentBackend::new(
            BackendId::DirectApi(DirectApiProvider::Anthropic),
            Some("claude-sonnet-4".into()),
            None,
            None,
        )));

        let (co, lines, frames, written) = open_test_coordinator(985_305).await;

        #[allow(clippy::too_many_arguments)]
        let drive_port = |co: Arc<Coordinator>,
                          mut lines: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
                          src_lane: Arc<Mutex<AgentBackend>>,
                          ap_lane: Arc<Mutex<AgentBackend>>,
                          adapter: Arc<MockAutopilotAdapter>,
                          lane_inbox: mpsc::UnboundedSender<super::super::super::lane::Msg>,
                          repo: PathBuf,
                          wt_dir: PathBuf,
                          repo_str: String,
                          wt_str: String,
                          git_json: String| {
            tokio::spawn(async move {
                let mut seq = 1u64;
                while let Ok(Some(line)) = lines.next_line().await {
                    let frame: Value = serde_json::from_str(&line).unwrap();
                    let event = &frame["data"];
                    let Some(ask) = event["ask"].as_u64() else {
                        continue;
                    };
                    let args = &event["args"];
                    match event["method"].as_str() {
                        Some("gitRunner") => apply_answer(&co.port, ask, Ok(&git_json)),
                        Some("text") => {
                            apply_answer(&co.port, ask, Ok(&json!(args["key"]).to_string()))
                        }
                        Some("sidecar") => {
                            let cwd = if args["tab"] == "ap-non-omp" {
                                &wt_str
                            } else {
                                &repo_str
                            };
                            apply_answer(
                                &co.port,
                                ask,
                                Ok(&json!({"cwd": cwd, "status": "ready", "device": false})
                                    .to_string()),
                            );
                        }
                        Some("facts") => {
                            let busy = ap_lane.lock().unwrap().is_streaming();
                            apply_answer(&co.port, ask, Ok(&json!({"busy": busy}).to_string()));
                        }
                        Some("dispatch") => {
                            let branch = "autopilot/2026-12-07";
                            sh(&repo, &["worktree", "add", "-q", "-b", branch, &wt_str]);
                            apply_answer(
                                &co.port,
                                ask,
                                Ok(&json!({
                                    "success": true,
                                    "data": { "path": wt_str, "branch": branch, "baseCwd": repo_str }
                                })
                                .to_string()),
                            );
                        }
                        Some("spawnTab") => {
                            let session = adapter
                                .start(SessionSpec::new("ap-non-omp", wt_dir.clone()))
                                .await
                                .unwrap();
                            let mut lane = ap_lane.lock().unwrap();
                            lane.active = Some(ActiveAgent {
                                adapter: adapter.clone(),
                                session_id: "mock-sess".into(),
                                session: Arc::new(tokio::sync::Mutex::new(session)),
                                pid: None,
                                capabilities: adapter.capabilities(),
                                streaming: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                            });
                            drop(lane);
                            apply_answer(
                                &co.port,
                                ask,
                                Ok(&json!({"tabId": "ap-non-omp"}).to_string()),
                            );
                        }
                        Some("ready") | Some("release") | Some("clearQueue") => {
                            apply_answer(&co.port, ask, Ok("null"))
                        }
                        Some("bridge") | Some("stock") => {
                            seq += 1;
                            let tab = args["tab"].as_str().unwrap_or("");
                            let is_ap = tab == "ap-non-omp";
                            let target_lane = if is_ap { &ap_lane } else { &src_lane };
                            let cwd = if is_ap { &wt_str } else { &repo_str };
                            let cmd = if event["method"] == "bridge" {
                                json!({
                                    "type": "autopilot_bridge",
                                    "method": args["method"],
                                    "params": args["params"],
                                })
                            } else {
                                args["command"].clone()
                            };
                            let resp = {
                                let mut lane = target_lane.lock().unwrap();
                                let mut no_reply = None;
                                match lane.dispatch_request(
                                    &cmd,
                                    tab,
                                    cwd,
                                    seq,
                                    1,
                                    10_000 + seq,
                                    lane_inbox.clone(),
                                    &mut no_reply,
                                    false,
                                ) {
                                    Ok(DispatchOutcome::Immediate(val)) => val,
                                    Ok(DispatchOutcome::Deferred) => {
                                        json!({"success": true, "data": {}})
                                    }
                                    Err(fault) => json!({
                                        "success": false,
                                        "code": fault.code,
                                        "error": fault.message,
                                    }),
                                }
                            };
                            apply_answer(&co.port, ask, Ok(&resp.to_string()));
                        }
                        other => panic!("unexpected port ask: {other:?} ({args})"),
                    }
                }
            })
        };

        let port_driver = drive_port(
            co.clone(),
            lines,
            src_lane.clone(),
            ap_lane.clone(),
            adapter.clone(),
            lane_inbox.clone(),
            repo.clone(),
            wt_dir.clone(),
            repo_str.clone(),
            wt_str.clone(),
            git_json.clone(),
        );

        let started = co
            .command(&CommandParams {
                call: 10,
                tab: "src-non-omp".into(),
                command: json!({ "type": "set_autopilot", "action": "start", "preset": "local" }),
                source: Source {
                    device: false,
                    cwd: repo_str.clone(),
                },
                today: "2026-12-07".into(),
                now: Some(10_000),
            })
            .await
            .expect("non-OMP autopilot start should succeed");
        assert_eq!(started["ok"], true);
        assert_eq!(started["tabId"], "ap-non-omp");
        assert_eq!(started["status"]["active"], true);
        assert_eq!(started["status"]["state"], "running");
        assert_eq!(
            ap_lane.lock().unwrap().approval_mode,
            ApprovalMode::FullAccess
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        {
            let recorded = turns.lock().unwrap();
            assert_eq!(recorded.len(), 1, "set_goal must launch Cycle #1");
            let first = &recorded[0];
            let sys = first.system_prompt.as_deref().unwrap_or("");
            assert!(sys.contains("<autopilot>"));
            assert!(sys.contains("SHIP POLICY (commit/local only)"));
            assert!(sys.contains("HARD LIMITS"));
            assert!(first.prompt.contains("Autopilot Cycle #1"));
            let guard = first
                .autopilot_guard
                .as_ref()
                .expect("autopilot_guard must be attached to non-OMP turn");
            assert!(
                guard
                    .tool_refusal("run_command", &json!({"command": "git push origin HEAD"}))
                    .is_some(),
                "local ship guard must block git push"
            );
        }

        {
            let mut lane = ap_lane.lock().unwrap();
            let turn_gen = lane.current_turn_gen();
            let _ = lane.translate_event(
                &AgentEvent::TurnStarted {
                    turn_id: Some("t1".into()),
                    model: Some("claude-sonnet-4".into()),
                    resume_handle: None,
                },
                turn_gen,
                "mock-sess",
                11_000,
            );
            std::fs::write(wt_dir.join("feature.txt"), "hello autopilot\n").unwrap();
            sh(&wt_dir, &["add", "feature.txt"]);
            sh(&wt_dir, &["commit", "-qm", "feat: add feature file"]);
            let _ = lane.translate_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "c1".into(),
                    name: "write_file".into(),
                    arguments: Some(Box::new(json!({"path": "feature.txt"}))),
                },
                turn_gen,
                "mock-sess",
                11_100,
            );
            let _ = lane.translate_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "c1".into(),
                    name: Some("write_file".into()),
                    output: Some("ok".into()),
                    is_error: false,
                },
                turn_gen,
                "mock-sess",
                11_150,
            );
            let _ = lane.translate_event(
                &AgentEvent::ToolCallStarted {
                    call_id: "c2".into(),
                    name: "run_command".into(),
                    arguments: Some(Box::new(json!({"command": "cargo test -p momo-core"}))),
                },
                turn_gen,
                "mock-sess",
                11_200,
            );
            let _ = lane.translate_event(
                &AgentEvent::ToolCallFinished {
                    call_id: "c2".into(),
                    name: Some("run_command".into()),
                    output: Some("test result: ok.".into()),
                    is_error: false,
                },
                turn_gen,
                "mock-sess",
                11_300,
            );
            let _ = lane.translate_event(
                &AgentEvent::Usage {
                    usage: TokenUsage {
                        input_tokens: 500,
                        output_tokens: 200,
                        cache_read_tokens: 0,
                        cache_write_tokens: 0,
                        reasoning_tokens: 0,
                        cost_usd: Some(0.02),
                        ..Default::default()
                    },
                },
                turn_gen,
                "mock-sess",
                11_350,
            );
            let _ = lane.translate_event(
                &AgentEvent::TextDelta {
                    text: "Committed feature.\n<autopilot-report>\n{\"area\":\"features\",\"title\":\"Add feature file\",\"summary\":\"Added feature.txt and verified tests.\",\"verify\":\"green\",\"check\":\"cargo test -p momo-core\"}\n</autopilot-report>".into(),
                    block_index: Some(0),
                },
                turn_gen,
                "mock-sess",
                11_400,
            );
        }

        let pending = {
            let mut lane = ap_lane.lock().unwrap();
            let (pending, _) = lane.take_autopilot_finalize(TurnFinishReason::Completed, 12_000);
            if let Some(active) = &lane.active {
                active
                    .streaming
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }
            pending.expect("completed cycle should produce finalize job")
        };
        let finalized = inspect_git_cycle(pending).await;
        let completion = ap_lane
            .lock()
            .unwrap()
            .complete_autopilot_cycle(finalized)
            .expect("completion frames");
        assert!(completion.continue_next);

        for frame in &completion.frames {
            if frame["type"] == "autopilot_cycle_end" {
                co.frame("ap-non-omp", frame);
            }
        }
        co.idle().await;

        let status_resp = co
            .command(&CommandParams {
                call: 11,
                tab: "ap-non-omp".into(),
                command: json!({ "type": "get_autopilot" }),
                source: Source {
                    device: false,
                    cwd: wt_str.clone(),
                },
                today: "2026-12-07".into(),
                now: Some(13_000),
            })
            .await
            .expect("get_autopilot should succeed");
        let st = &status_resp["status"];
        assert_eq!(st["active"], true);
        assert_eq!(st["state"], "running");
        let cycles = st["cycles"].as_array().unwrap();
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0]["area"], "features");
        assert_eq!(cycles[0]["title"], "Add feature file");
        assert_eq!(cycles[0]["verify"], "green");
        assert_eq!(cycles[0]["checkCommand"], "cargo test -p momo-core");
        assert!(cycles[0]["commit"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(cycles[0]["tokens"], 700);

        let _stopped = co
            .command(&CommandParams {
                call: 12,
                tab: "ap-non-omp".into(),
                command: json!({ "type": "set_autopilot", "action": "stop" }),
                source: Source {
                    device: false,
                    cwd: wt_str.clone(),
                },
                today: "2026-12-07".into(),
                now: Some(14_000),
            })
            .await
            .expect("stop should succeed");
        co.idle().await;

        let ended = co
            .command(&CommandParams {
                call: 13,
                tab: "ap-non-omp".into(),
                command: json!({ "type": "get_autopilot" }),
                source: Source {
                    device: false,
                    cwd: wt_str.clone(),
                },
                today: "2026-12-07".into(),
                now: Some(15_000),
            })
            .await
            .expect("post-stop status should succeed");
        assert_eq!(ended["status"]["state"], "ended");
        assert_eq!(ended["status"]["reason"], "user");
        assert_eq!(ap_lane.lock().unwrap().approval_mode, ApprovalMode::Ask);
        assert!(ap_lane.lock().unwrap().goal.is_none());

        co.port.close();
        drop(frames);
        let _ = port_driver.await;
        written.await.unwrap().unwrap();
    }
}
