//! A turn the core held to a [`TurnPermissionScope`]: a bot's memory upkeep, started by `runtime/wake.rs`. The core issues the scope from its own records (the bot's
//! upkeep schedule and home chat), never from a model's words or the prompt, and enforces it twice: the tab's tool
//! boundary (omp's bridge `turn-scope.ts`, a direct API's tool loop) refuses what the policy refuses, and every control
//! tool call from the scoped chat meets [`AgentControl::scope_refusal`] here. The core's hold lasts from before the
//! wake's delivery until the tab's boundary released the scope (its turn ended, however it ended, or the tab went),
//! never only until the run was reported, and the next turn of the same chat has the chat's own permissions again.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use super::AgentControl;
use super::host::Deadline;
use super::types::{ControlTab, Tool};
use crate::agent::TurnPermissionScope;
use crate::agent::permission_scope::{control_refusal, refusal};

/// One scoped turn: which chat, for which bot, the wake run that holds it and the token only its own clear carries
/// (the tab's boundary releases nothing for another).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopedTurn {
    pub scope: TurnPermissionScope,
    pub bot: String,
    pub run: String,
    pub token: String,
}

/// A scope its run no longer follows, held by the core until the tab's boundary released it.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopeRelease {
    pub session_path: String,
    pub token: String,
    pub tab_id: Option<String>,
}

/// How long one ask of a tab about a scope waits.
const RELEASE_ASK_MS: u64 = 10_000;
/// How many times a scope's ask is sent while its answer is lost (`Tuning::scope_ask_retry_ms`, doubling between).
pub const SCOPE_ASK_ATTEMPTS: u32 = 5;

/// How a scope's turn ended, as the tab's boundary kept it (`turn-scope.ts` `TurnEnd`).
#[derive(Clone, Debug, PartialEq)]
pub enum TurnEnd {
    /// Its terminal `agent_end`, with the last assistant message's stop reason and error.
    Ended {
        stop_reason: Option<String>,
        error: Option<String>,
    },
    /// Admitted, and stock's prompt settled before the turn started (its setup or delivery failed).
    Failed { error: Option<String> },
    /// The core's stop (`agent_turn_scope` `stop`) ended it.
    Stopped,
}

impl TurnEnd {
    fn of(end: &Value) -> Option<TurnEnd> {
        let text = |name: &str| {
            end.get(name)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        match end.get("status").and_then(Value::as_str)? {
            "ended" => Some(TurnEnd::Ended {
                stop_reason: text("stopReason"),
                error: text("error"),
            }),
            "failed" => Some(TurnEnd::Failed {
                error: text("error"),
            }),
            "stopped" => Some(TurnEnd::Stopped),
            _ => None,
        }
    }
}

/// The tab and token a scope's question goes to (`reconcile_scope`).
pub type ScopeTarget = (String, String);

/// How the tab's boundary answered about one scope's token (`agent_turn_scope` `clear`).
#[derive(Clone, Debug, PartialEq)]
pub enum ScopeAsk {
    /// Nothing holds the tab for the token any more; `end`: how its turn ended, when it was admitted there.
    Released { end: Option<TurnEnd> },
    /// Its turn runs, or goes on (a retry's, a compaction's continuation): the tab lets go at its terminal end.
    Held,
    /// The tab is gone: the scope went with its omp.
    Gone,
    /// No answer came after every attempt.
    Unanswered,
}

impl AgentControl {
    /// Holds the chat `session_path` to `scope` for run `run`.
    pub fn scope_turn(&self, session_path: &str, scoped: ScopedTurn) {
        self.mem()
            .turn_scopes
            .insert(session_path.to_owned(), scoped);
    }

    /// Ends run `run`'s hold on `session_path` (a newer run's hold stays). Whether it held one. A chat that moved to
    /// another session file since (`promote_turn_scope`) has the run's hold at its new path, and it goes there.
    pub fn unscope_turn(&self, session_path: &str, run: &str) -> bool {
        let mut mem = self.mem();
        let path = if mem
            .turn_scopes
            .get(session_path)
            .is_some_and(|held| held.run == run)
        {
            Some(session_path.to_owned())
        } else {
            mem.turn_scopes
                .iter()
                .find(|(_, held)| held.run == run)
                .map(|(path, _)| path.clone())
        };
        path.is_some_and(|path| mem.turn_scopes.remove(&path).is_some())
    }

    /// The chat at `old` moved to another account or runtime and lives at `new` (`promote_local_session`): its hold,
    /// and a release still waiting for its tab, move with it in one step, so the chat stays held at `new` and the
    /// run's end lets go of it there.
    pub fn promote_turn_scope(&self, old: &str, new: &str) {
        let mut mem = self.mem();
        if let Some(held) = mem.turn_scopes.remove(old) {
            mem.turn_scopes.insert(new.to_owned(), held);
        }
        for release in mem.scope_releases.values_mut() {
            if release.session_path == old {
                new.clone_into(&mut release.session_path);
            }
        }
    }

    /// The scope `caller`'s chat runs under now, if any. Only a tab of this computer is ever scoped.
    pub fn turn_scope_of(&self, caller: &ControlTab) -> Option<ScopedTurn> {
        if caller.device.is_some() {
            return None;
        }
        let path = caller
            .session_path
            .as_deref()
            .filter(|path| !path.is_empty())?;
        self.mem().turn_scopes.get(path).cloned()
    }

    /// Why the control tool call `tool` with `args` from `caller` is refused by the scope its chat runs under; None
    /// when it is not scoped or the call may run. Memory upkeep may propose changes for its own bot only.
    pub fn scope_refusal(&self, caller: &ControlTab, tool: Tool, args: &Value) -> Option<String> {
        let scoped = self.turn_scope_of(caller)?;
        let action = args.get("action").and_then(Value::as_str);
        if let Some(reason) = control_refusal(scoped.scope, tool.name(), action) {
            return Some(reason);
        }
        if tool == Tool::Bot
            && let Some(named) = args
                .get("bot")
                .and_then(Value::as_str)
                .filter(|key| !key.trim().is_empty())
            && self
                .bots()
                .find(named)
                .is_none_or(|bot| bot.id != scoped.bot)
        {
            return Some(refusal(&format!("momo_bot for another bot ({named})")));
        }
        None
    }

    /// Run `run`'s scope goes once its tab's boundary released it: asked now, and again at each of the tab's idles and
    /// after a growing pause (`try_release_scope`) until it says it did, which it does only once no turn runs (a stopped turn's abort
    /// included); a tab that closed took the scope with its omp. Until then the chat stays held here too.
    pub fn release_scope(&self, run: &str, release: ScopeRelease) {
        self.mem().scope_releases.insert(run.to_owned(), release);
        self.try_release_scope(run);
    }

    /// Asks tab `tab` how the scope `token` names stands, which also releases what is left of it there. A lost or
    /// failed answer is asked again, `SCOPE_ASK_ATTEMPTS` times with a doubling pause, so an answer dropped after the
    /// turn's end never strands the chat's hold until some later idle.
    pub async fn ask_scope(&self, tab: &str, token: &str) -> ScopeAsk {
        let mut pause = std::time::Duration::from_millis(self.tuning.scope_ask_retry_ms);
        for attempt in 0..SCOPE_ASK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(pause).await;
                pause *= 2;
            }
            if !self
                .host
                .state()
                .tabs
                .iter()
                .any(|known| known.tab_id == tab)
            {
                return ScopeAsk::Gone;
            }
            let answer = self
                .host
                .command(
                    tab,
                    &json!({ "type": "agent_turn_scope", "action": "clear", "token": token }),
                    Deadline::Ms(RELEASE_ASK_MS),
                )
                .await;
            let Ok(answer) = answer else { continue };
            let data = answer.data.as_ref();
            match (
                answer.success,
                data.and_then(|data| data.get("released"))
                    .and_then(Value::as_bool),
            ) {
                (true, Some(true)) => {
                    return ScopeAsk::Released {
                        end: data.and_then(|data| data.get("end")).and_then(TurnEnd::of),
                    };
                }
                (true, Some(false)) => return ScopeAsk::Held,
                _ => {}
            }
        }
        ScopeAsk::Unanswered
    }

    /// Asks the tab, by `target` (the tab and token still asked about; None once nothing is), how a scope stands
    /// until `settle` takes an answer (returns true): at once, then after a pause that doubles from
    /// `Tuning::scope_reconcile_ms` up to `scope_reconcile_max_ms`, so a scope still held (stock's `idle` comes before
    /// the boundary's own async `agent_end`) or unanswered (the link dropped) is settled once its turn ended or the tab
    /// answers again, with no later idle. One question per `key`: asked again for it, the running one asks at once.
    pub fn reconcile_scope(
        &self,
        key: String,
        target: impl Fn() -> Option<ScopeTarget> + Send + 'static,
        mut settle: impl FnMut(&ScopeTarget, ScopeAsk) -> bool + Send + 'static,
    ) {
        let nudge = {
            let mut mem = self.mem();
            if let Some(running) = mem.scope_probes.get(&key) {
                running.notify_one();
                return;
            }
            let nudge = Arc::new(tokio::sync::Notify::new());
            mem.scope_probes.insert(key.clone(), nudge.clone());
            nudge
        };
        let control = self.clone();
        tokio::spawn(async move {
            let first = Duration::from_millis(control.tuning.scope_reconcile_ms);
            let most = Duration::from_millis(control.tuning.scope_reconcile_max_ms).max(first);
            let mut pause = first;
            while let Some(asked) = target() {
                let answer = control.ask_scope(&asked.0, &asked.1).await;
                if settle(&asked, answer) {
                    break;
                }
                // Asked for again (an idle of its tab): its turn likely just ended, so the pauses start over.
                let nudged = tokio::select! {
                    () = tokio::time::sleep(pause) => false,
                    () = nudge.notified() => true,
                };
                pause = if nudged { first } else { (pause * 2).min(most) };
            }
            let mut mem = control.mem();
            if mem
                .scope_probes
                .get(&key)
                .is_some_and(|running| Arc::ptr_eq(running, &nudge))
            {
                mem.scope_probes.remove(&key);
            }
        });
    }

    /// Asks the tab to release run `run`'s scope by its token; the core's hold goes when it did, or when the tab is
    /// gone. While its turn runs (or its answer is lost) it is asked again (`reconcile_scope`), and at each idle.
    pub fn try_release_scope(&self, run: &str) {
        let Some(release) = self.mem().scope_releases.get(run).cloned() else {
            return;
        };
        if release.tab_id.is_none() {
            self.scope_released(run);
            return;
        }
        let (current, control) = (self.clone(), self.clone());
        let (asked_run, settled_run) = (run.to_owned(), run.to_owned());
        self.reconcile_scope(
            format!("release:{run}"),
            move || {
                let mem = current.mem();
                let held = mem.scope_releases.get(&asked_run)?;
                Some((held.tab_id.clone()?, held.token.clone()))
            },
            move |(_, token), answer| {
                if !matches!(answer, ScopeAsk::Released { .. } | ScopeAsk::Gone) {
                    return false;
                }
                if control
                    .mem()
                    .scope_releases
                    .get(&settled_run)
                    .is_some_and(|held| held.token == *token)
                {
                    control.scope_released(&settled_run);
                }
                true
            },
        );
    }

    /// Run `run`'s scope is gone from its tab: the core's hold goes too (a newer run's stays).
    pub fn scope_released(&self, run: &str) {
        let release = self.mem().scope_releases.remove(run);
        if let Some(release) = release {
            self.unscope_turn(&release.session_path, run);
        }
    }

    /// The runs whose scope waits for a release from tab `tab_id`.
    pub fn scope_releases_on(&self, tab_id: &str) -> Vec<String> {
        self.mem()
            .scope_releases
            .iter()
            .filter(|(_, release)| release.tab_id.as_deref() == Some(tab_id))
            .map(|(run, _)| run.clone())
            .collect()
    }

    /// Forgets every scope waiting for its release, and the core's hold on each.
    pub fn drop_scope_releases(&self) {
        let released: Vec<(String, ScopeRelease)> = self.mem().scope_releases.drain().collect();
        for (run, release) in released {
            self.unscope_turn(&release.session_path, &run);
        }
    }
}
