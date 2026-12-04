//! A turn the core held to a [`TurnPermissionScope`]: a bot's background Look around (`work/bots.rs`
//! `Routine::LookAround`, woken by `runtime/wake.rs`). The core issues the scope from its own records (the bot's Look
//! around schedule and home chat), never from a model's words or the prompt, and enforces it twice: the tab's tool
//! boundary (omp's bridge `turn-scope.ts`, a direct API's tool loop) refuses what the policy refuses, and every control
//! tool call from the scoped chat meets [`AgentControl::scope_refusal`] here. The core's hold lasts from before the
//! wake's delivery until the tab's boundary released the scope (its turn ended, however it ended, or the tab went),
//! never only until the run was reported, and the next turn of the same chat has the chat's own permissions again.

use serde_json::{Value, json};

use super::AgentControl;
use super::host::Deadline;
use super::types::{ControlTab, Tool};
use crate::agent::TurnPermissionScope;
use crate::agent::permission_scope::{control_refusal, refusal};
use crate::agentctl::journal::bots::BotRecord;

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

/// How the tab's boundary answered about one scope's token (`agent_turn_scope` `clear`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScopeAsk {
    /// Nothing holds the tab for the token any more; `ended`: its turn ran there and ended.
    Released { ended: bool },
    /// Its turn runs, or goes on (a retry's, a compaction's continuation): the tab lets go at its terminal end.
    Held,
    /// The tab is gone: the scope went with its omp.
    Gone,
    /// No answer came after every attempt.
    Unanswered,
}

impl AgentControl {
    /// The bot whose Look around `schedule` is and whose home chat is `session_path`: what makes a wake a Look around.
    pub fn look_around_of(&self, schedule: Option<&str>, session_path: &str) -> Option<BotRecord> {
        let schedule = schedule.filter(|id| !id.is_empty())?;
        self.bots()
            .all()
            .iter()
            .find(|bot| {
                bot.look_around.as_deref() == Some(schedule)
                    && bot.home.as_deref() == Some(session_path)
            })
            .cloned()
    }

    /// Holds the chat `session_path` to `scope` for run `run`.
    pub fn scope_turn(&self, session_path: &str, scoped: ScopedTurn) {
        self.mem()
            .turn_scopes
            .insert(session_path.to_owned(), scoped);
    }

    /// Ends run `run`'s hold on `session_path` (a newer run's hold stays). Whether it held one.
    pub fn unscope_turn(&self, session_path: &str, run: &str) -> bool {
        let mut mem = self.mem();
        if mem
            .turn_scopes
            .get(session_path)
            .is_some_and(|held| held.run == run)
        {
            mem.turn_scopes.remove(session_path);
            return true;
        }
        false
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
    /// when it is not scoped or the call may run. A Look around may record suggestions for its own bot only.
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

    /// Run `run`'s scope goes once its tab's boundary released it: asked now, and again at each of the tab's idles
    /// (`try_release_scope`) until it says it did, which it does only once no turn runs (a stopped turn's abort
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
            let field = |name: &str| {
                answer
                    .data
                    .as_ref()
                    .and_then(|data| data.get(name))
                    .and_then(Value::as_bool)
            };
            match (answer.success, field("released")) {
                (true, Some(true)) => {
                    return ScopeAsk::Released {
                        ended: field("ended") == Some(true),
                    };
                }
                (true, Some(false)) => return ScopeAsk::Held,
                _ => {}
            }
        }
        ScopeAsk::Unanswered
    }

    /// Asks the tab to release run `run`'s scope by its token; the core's hold goes when it did, or when the tab is
    /// gone. While its turn runs the tab's next idle asks again.
    pub fn try_release_scope(&self, run: &str) {
        let Some(release) = self.mem().scope_releases.get(run).cloned() else {
            return;
        };
        let Some(tab) = release.tab_id.clone() else {
            self.scope_released(run);
            return;
        };
        let (control, run) = (self.clone(), run.to_owned());
        tokio::spawn(async move {
            let answer = control.ask_scope(&tab, &release.token).await;
            if matches!(answer, ScopeAsk::Released { .. } | ScopeAsk::Gone)
                && control
                    .mem()
                    .scope_releases
                    .get(&run)
                    .is_some_and(|held| held.token == release.token)
            {
                control.scope_released(&run);
            }
        });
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
