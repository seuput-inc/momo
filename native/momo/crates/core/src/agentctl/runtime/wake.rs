//! A session's own wake-up (`momo_schedule` with `target: "self"`, run by `ScheduleService`): the schedule's prompt
//! reaches that session as a mail that starts a turn, through the outbox like every report (an omp that misses it
//! gets it again). Main reaches the session (`reach`: an asleep tab is started, a session no tab holds is opened in a
//! background tab of the front window, a failure fails the run); the core keeps the mail, hands it to the tab and then
//! follows the turn it started (or the one it joined): the run ends when that turn ends, with the turn's error if it
//! failed; a tab closed meanwhile, or no turn within `wake_turn_start_ms`, fails it. Main is told with `wakeDone`.
//!
//! A bot's Look around (the wake of its `look_around` schedule into its home chat) runs read-only
//! (`service/turn_scope.rs`): its backend must be one Momo can hold to that scope, checked before anything is reached
//! or sent; its home chat must be between turns. The core holds the chat first, under a token of its own, then the
//! tab's boundary takes the scope and the wake-up in one step that refuses a chat in a turn (`agent_turn_scope`
//! `start`, never an aside into someone else's turn and never through the outbox, so it is never replayed later). The
//! run is followed only by the turn it started; when it ends, however it ends (done, failed, stopped, timed out, the
//! port gone), the core keeps its hold until the tab's boundary released the scope for that token, which it does only
//! once no turn runs. A schedule marked as a Look around that is no longer the bot's current one wakes nothing.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinHandle;

use super::activity::{Activity, ActivityKind};
use super::{Runtime, runtime_of};
use crate::agent::{HarnessCapability, RequiredCapabilities, TurnPermissionScope};
use crate::agentctl::journal::mail_outbox::OutboxMail;
use crate::agentctl::rules::mail::{Mail, MailDelivery, MailKind, mail_details, mail_text};
use crate::agentctl::service::fail::{Fail, R};
use crate::agentctl::service::host::{Deadline, HostState};
use crate::agentctl::service::turn_scope::{ScopeRelease, ScopedTurn};
use crate::agentctl::service::types::LOOK_AROUND_ROUTINE;
use crate::server::{Call, Fault, Registry, Reply, at_once};

/// A run waiting for the turn its wake-up mail starts.
pub struct Wake {
    session_path: String,
    started: bool,
    /// After the delivery any `idle` ends the turn the mail started or joined: a turn that starts and ends within one
    /// event batch is announced as `idle` alone, with no `busy` before it.
    delivered: bool,
    tab_id: Option<String>,
    /// The exit code a stopped run reports (`SUPERVISOR_STOPPED_CODE`).
    stopped_code: i64,
    timer: Option<JoinHandle<()>>,
    /// The run holds its session to a turn scope (a Look around): the token its release carries. Set before the tab
    /// is asked, so whatever happens next ends in a release.
    scope: Option<String>,
}

impl Wake {
    pub fn cancel(self) {
        if let Some(timer) = self.timer {
            timer.abort();
        }
    }
}

/// The tab holding `session_path` on this computer (`pool.sessionOwner(path)?.tabId`).
fn owner_of<'a>(
    state: &'a HostState,
    session_path: &str,
) -> Option<&'a crate::agentctl::service::types::ControlTab> {
    state
        .tabs
        .iter()
        .find(|tab| tab.session_path.as_deref() == Some(session_path) && tab.device.is_none())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WakeParams {
    port: u64,
    run_id: String,
    session_path: String,
    /// The schedule's name with its prefix taken off ("Scheduled wake" when nothing is left).
    from_title: String,
    /// The schedule's prompt.
    text: String,
    stopped_code: i64,
    /// The schedule that woke the session: a bot's Look around one runs read-only.
    #[serde(default)]
    schedule_id: Option<String>,
    /// What the schedule itself says it is (`ScheduleDraft.routine`, written by the core when it made it).
    #[serde(default)]
    routine: Option<WakeRoutine>,
}

/// `ScheduleDraft.routine`: the bot routine a schedule was made for.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WakeRoutine {
    pub kind: String,
    #[serde(default)]
    pub bot: Option<String>,
}

/// A fresh token for one scoped run.
fn scope_token() -> String {
    let mut bytes = [0u8; 16];
    let _ = crate::sys::random(&mut bytes);
    crate::hex(&bytes)
}

/// How long a Look around waits for its home chat's tab and for the tab to take its scope.
const LOOK_SCOPE_MS: u64 = 30_000;

fn refused(message: String, code: &str) -> Fail {
    Fail::Other {
        message,
        code: Some(code.to_owned()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopParams {
    port: u64,
    run_id: String,
}

impl Runtime {
    /// Delivers the wake-up of run `run_id` to the session `session_path` and follows its turn. Fails when the session
    /// cannot be reached (no window to open it in, the open failed): nothing is kept then.
    #[allow(clippy::too_many_arguments)]
    pub async fn wake(
        self: &Arc<Self>,
        run_id: &str,
        session_path: &str,
        from_title: &str,
        text: &str,
        stopped_code: i64,
        schedule_id: Option<&str>,
        routine: Option<&WakeRoutine>,
    ) -> R<()> {
        // A paused bot is woken by nothing: the run fails with the same words a send to it gets.
        if let Some(name) = self.control.paused_bot_of(session_path) {
            return Err(Fail::Tool(format!("The bot {name} is paused")));
        }
        let look = self.control.look_around_of(schedule_id, session_path);
        // A schedule made as a Look around stays one: when it is not the bot's current Look around (its record moved
        // on, the bot or its home chat changed, the old schedule outlived its removal) it wakes nothing, never a turn
        // with the chat's own permissions.
        if let Some(routine) = routine.filter(|routine| routine.kind == LOOK_AROUND_ROUTINE)
            && look
                .as_ref()
                .is_none_or(|bot| routine.bot.as_deref() != Some(bot.id.as_str()))
        {
            return Err(refused(
                "This Look around is no longer its bot's: nothing was sent. Turn the bot's Look around on again to \
                 schedule it anew."
                    .to_owned(),
                "stale_look_around",
            ));
        }
        // A Look around runs only where Momo can hold it to reading: refused before anything is reached or sent.
        let read_only = RequiredCapabilities::none().with(HarnessCapability::ReadOnlyLookAround);
        if let Some(bot) = &look
            && let Err(gap) = crate::agent::registry::preflight(
                bot.effective_backend(),
                &read_only,
                crate::agent::registry::DEFAULT_PREFERENCE_ORDER
                    .iter()
                    .copied(),
            )
        {
            return Err(refused(
                format!(
                    "The Look around of the bot {} did not start: {}",
                    bot.name,
                    gap.message()
                ),
                crate::agent::CapabilityGap::CODE,
            ));
        }
        // Watched from before the delivery, so a turn that starts and ends at once is never missed.
        {
            let state = self.host().state();
            let owner = owner_of(&state, session_path);
            self.rt().wakes.insert(
                run_id.to_owned(),
                Wake {
                    session_path: session_path.to_owned(),
                    started: owner.is_some_and(|tab| tab.busy),
                    delivered: false,
                    tab_id: owner.map(|tab| tab.tab_id.clone()),
                    stopped_code,
                    timer: None,
                    scope: None,
                },
            );
        }
        let reached = self.host().reach(session_path).await;
        let existing = match reached {
            Ok(tab) => tab,
            Err(error) => {
                if let Some(wake) = self.rt().wakes.remove(run_id) {
                    wake.cancel();
                }
                return Err(error);
            }
        };
        let id = format!("wake-{run_id}");
        let mut mail = Mail::new(
            &id,
            "momo",
            from_title,
            existing.as_deref().unwrap_or(""),
            MailKind::Note,
            text,
            self.control.now(),
        );
        mail.instruction =
            Some("One of your routines started this turn: act on it now.".to_owned());
        let (content, mut details) = (mail_text(&mail), mail_details(&mail));
        if let Some(bot) = &look {
            // The scope and the wake-up reach the tab together, or neither does.
            details["turnScope"] = json!(TurnPermissionScope::ReadOnlyLookAround.name());
            if let Err(error) = self
                .scope_look(run_id, session_path, bot, &content, &details)
                .await
            {
                // Whatever the tab took is released by its token, and the core's hold goes only after that.
                let wake = self.rt().wakes.remove(run_id);
                if let Some(wake) = wake {
                    self.release_scope(run_id, &wake);
                    wake.cancel();
                }
                return Err(error);
            }
        } else {
            let delivery = MailDelivery {
                trigger_turn: true,
                aside: true,
            };
            // Kept until the session's journal holds it, and sent to its tab when there is one; with none yet, or its
            // omp starting, the outbox pass sends it once the tab answers.
            let outbox = self.host().outbox().cloned();
            if let Some(outbox) = &outbox {
                outbox.keep(OutboxMail {
                    id: id.clone(),
                    session_path: session_path.to_owned(),
                    device: None,
                    from: None,
                    from_device: None,
                    content: content.clone(),
                    details: details.clone(),
                    delivery,
                    attachments: None,
                    attachments_corrupt: false,
                    at: mail.at,
                });
            }
            if let Some(tab) = existing {
                let (me, outbox) = (self.clone(), outbox);
                tokio::spawn(async move {
                    if let Ok(Some(answer)) = me
                        .host()
                        .send_mail(&tab, &content, &details, delivery)
                        .await
                        && answer.duplicate
                        && answer.journaled
                        && let Some(outbox) = outbox
                    {
                        outbox.settle(&id);
                    }
                });
            }
        }
        let state = self.host().state();
        let owner = owner_of(&state, session_path);
        let timer = {
            let (me, run) = (self.clone(), run_id.to_owned());
            let wait = Duration::from_millis(self.config.wake_turn_start_ms);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let late = me.rt().wakes.get(&run).is_some_and(|wake| !wake.started);
                if late {
                    me.finish_wake(
                        &run,
                        None,
                        Some("The session started no turn on the wake-up within 2 minutes".into()),
                    );
                }
            })
        };
        let mut rt = self.rt();
        match rt.wakes.get_mut(run_id) {
            Some(wake) => {
                wake.delivered = true;
                if let Some(tab) = owner {
                    wake.tab_id = Some(tab.tab_id.clone());
                    if tab.busy {
                        wake.started = true;
                    }
                }
                wake.timer = Some(timer);
            }
            // The turn ended before the delivery returned: main was told already.
            None => timer.abort(),
        }
        Ok(())
    }

    /// Holds the home chat `session_path` of `bot` to its Look around's scope for run `run_id` and starts the turn:
    /// the core's control-tool boundary first, under a fresh token, then the tab's boundary with the wake-up in one
    /// step (`agent_turn_scope` `start`), which refuses a chat in a turn. Fails when the chat runs a turn now, its tab
    /// does not come up, its backend cannot take the scope or the tab refused; the caller then releases the token.
    async fn scope_look(
        &self,
        run_id: &str,
        session_path: &str,
        bot: &crate::agentctl::journal::bots::BotRecord,
        content: &str,
        details: &serde_json::Value,
    ) -> R<String> {
        let tab = self
            .host()
            .wait_for(Some(LOOK_SCOPE_MS), |state| {
                owner_of(state, session_path)
                    .filter(|tab| tab.status.is_up())
                    .cloned()
            })
            .await
            .ok_or_else(|| {
                Fail::Tool(format!(
                    "The Look around of the bot {} did not start: its home chat did not open.",
                    bot.name
                ))
            })?;
        if tab.busy {
            return Err(refused(
                format!(
                    "The Look around of the bot {} did not start: its home chat is in a turn, which a read-only look never joins.",
                    bot.name
                ),
                "busy",
            ));
        }
        let backend = tab.backend.unwrap_or(crate::agent::BackendId::Omp);
        if !backend.supports(HarnessCapability::ReadOnlyLookAround) {
            return Err(refused(
                format!(
                    "The Look around of the bot {} did not start: {} cannot hold a turn to read_only_look_around.",
                    bot.name,
                    crate::agent::backend_display_name(backend)
                ),
                crate::agent::CapabilityGap::CODE,
            ));
        }
        let scope = TurnPermissionScope::ReadOnlyLookAround;
        let token = scope_token();
        {
            // Marked before the tab is asked: an answer lost or late still ends in a release of this token.
            let mut rt = self.rt();
            let Some(wake) = rt.wakes.get_mut(run_id) else {
                return Err(Fail::other(
                    "The Look around was stopped before it started.",
                ));
            };
            wake.scope = Some(token.clone());
            wake.tab_id = Some(tab.tab_id.clone());
        }
        self.control.scope_turn(
            session_path,
            ScopedTurn {
                scope,
                bot: bot.id.clone(),
                run: run_id.to_owned(),
                token: token.clone(),
            },
        );
        let answer = self
            .host()
            .command(
                &tab.tab_id,
                &json!({
                    "type": "agent_turn_scope",
                    "action": "start",
                    "scope": scope.name(),
                    "bot": bot.id,
                    "token": token,
                    "content": content,
                    "details": details,
                }),
                Deadline::Ms(LOOK_SCOPE_MS),
            )
            .await?;
        if !answer.success {
            return Err(refused(
                format!(
                    "The Look around of the bot {} did not start: its chat could not be held to reading ({}).",
                    bot.name,
                    answer.error.unwrap_or_default()
                ),
                answer
                    .code
                    .as_deref()
                    .unwrap_or(crate::agent::CapabilityGap::CODE),
            ));
        }
        Ok(tab.tab_id)
    }

    /// Stops the run: the exit code a stopped run reports goes to main, and with it who held the session and whether
    /// its turn had started, so main can abort that turn. A Look around's scope stays held until that turn ended.
    pub fn wake_stop(&self, run_id: &str) -> (Option<String>, bool) {
        let state = self.host().state();
        let (path, started) = {
            let rt = self.rt();
            match rt.wakes.get(run_id) {
                Some(wake) => (Some(wake.session_path.clone()), wake.started),
                None => (None, false),
            }
        };
        let holder = path
            .as_deref()
            .and_then(|path| owner_of(&state, path))
            .map(|tab| tab.tab_id.clone());
        let code = self.rt().wakes.get(run_id).map(|wake| wake.stopped_code);
        if let Some(code) = code {
            self.finish_wake(run_id, Some(code), None);
        }
        (holder, started)
    }

    /// Ends run `run_id`: main is told how. A Look around's scope is released by its token, not dropped here.
    fn finish_wake(&self, run_id: &str, code: Option<i64>, error: Option<String>) {
        let Some(wake) = self.rt().wakes.remove(run_id) else {
            return;
        };
        self.release_scope(run_id, &wake);
        wake.cancel();
        let mut done = json!({ "runId": run_id, "code": code });
        if let Some(error) = error {
            done["error"] = json!(error);
        }
        self.host().port().tell("wakeDone", &done);
    }

    /// The scope `wake` held goes once the tab's boundary released it (`AgentControl::release_scope`).
    fn release_scope(&self, run_id: &str, wake: &Wake) {
        if let Some(token) = wake.scope.clone() {
            self.control.release_scope(
                run_id,
                ScopeRelease {
                    session_path: wake.session_path.clone(),
                    token,
                    tab_id: wake.tab_id.clone(),
                },
            );
        }
    }

    /// The port closed: no tab can be asked any more and no control-tool call comes through it, so the core forgets
    /// every hold and a later port starts clean; each tab's boundary releases its own when its turn ends.
    pub(super) fn drop_scopes(&self) {
        let runs: Vec<(String, String)> = self
            .rt()
            .wakes
            .iter()
            .filter(|(_, wake)| wake.scope.is_some())
            .map(|(run, wake)| (run.clone(), wake.session_path.clone()))
            .collect();
        for (run, path) in runs {
            self.control.unscope_turn(&path, &run);
        }
        self.control.drop_scope_releases();
    }

    /// A tab's activity, as every run waiting for its turn watches it.
    pub(super) fn wake_activity(&self, activity: &Activity) {
        // A scope waiting for its release is asked again once the tab is between turns, and goes with a closed tab.
        for run in self.control.scope_releases_on(&activity.tab_id) {
            match activity.kind {
                ActivityKind::Released => self.control.scope_released(&run),
                ActivityKind::Idle => self.control.try_release_scope(&run),
                _ => {}
            }
        }
        let runs: Vec<String> = {
            let state = self.host().state();
            let mut rt = self.rt();
            if rt.wakes.is_empty() {
                return;
            }
            let mut watching = Vec::new();
            for (run, wake) in rt.wakes.iter_mut() {
                if let Some(tab) = owner_of(&state, &wake.session_path) {
                    wake.tab_id = Some(tab.tab_id.clone());
                }
                if wake.tab_id.as_deref() != Some(activity.tab_id.as_str()) {
                    continue;
                }
                if activity.kind == ActivityKind::Busy {
                    wake.started = true;
                }
                if matches!(activity.kind, ActivityKind::Released | ActivityKind::Idle) {
                    // A Look around follows only the turn it started: an idle before that turn was seen working (a
                    // late one of the turn before, a tab's own refresh) ends nothing.
                    let turn = wake.started || (wake.delivered && wake.scope.is_none());
                    watching.push((run.clone(), turn));
                }
            }
            watching
                .into_iter()
                .filter(|(_, turn)| activity.kind == ActivityKind::Released || *turn)
                .map(|(run, _)| run)
                .collect()
        };
        for run in runs {
            if activity.kind == ActivityKind::Released {
                self.finish_wake(
                    &run,
                    None,
                    Some("The session's tab closed before its turn ended".into()),
                );
                continue;
            }
            let outcome = activity.outcome.clone().unwrap_or_default();
            match outcome.stop_reason.as_deref() {
                Some("aborted") => {
                    let code = self.rt().wakes.get(&run).map(|wake| wake.stopped_code);
                    self.finish_wake(&run, code, None);
                }
                Some("error") => self.finish_wake(
                    &run,
                    None,
                    Some(
                        outcome
                            .error_message
                            .filter(|message| !message.is_empty())
                            .unwrap_or_else(|| "The turn ended with an error".into()),
                    ),
                ),
                _ => self.finish_wake(&run, Some(0), None),
            }
        }
    }
}

/// `agentRuntime.wake`: see `Runtime::wake`.
async fn wake_call(call: Call) -> Result<Reply, Fault> {
    let params: WakeParams = call.params()?;
    let runtime = runtime_of(params.port)?;
    match runtime
        .wake(
            &params.run_id,
            &params.session_path,
            &params.from_title,
            &params.text,
            params.stopped_code,
            params.schedule_id.as_deref(),
            params.routine.as_ref(),
        )
        .await
    {
        Ok(()) => Reply::json(&()),
        Err(error) => Err(super::fault_of(&error)),
    }
}

/// `agentRuntime.wakeStop {port, runId}` → `{holder, started}`. Done as its line is read, after the activity before it.
fn wake_stop_call(call: &Call) -> Result<Reply, Fault> {
    let params: StopParams = call.params()?;
    let (holder, started) = runtime_of(params.port)?.wake_stop(&params.run_id);
    Reply::json(&json!({ "holder": holder, "started": started }))
}

pub fn register(registry: &mut Registry) {
    registry.add("agentRuntime.wake", |call| Box::pin(wake_call(call)));
    registry.add("agentRuntime.wakeStop", |call| {
        at_once(wake_stop_call(&call))
    });
}
