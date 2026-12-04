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
//! tab's boundary takes the scope and starts the wake-up's own turn in one step that refuses a chat in a turn or
//! setting up a prompt (`agent_turn_scope` `start`, never a steer or an aside into someone else's turn and never
//! through the outbox, so it is never replayed later). The run follows only the turn of its token: at each idle of its
//! tab the core asks the tab how that token's turn stands (`follow_scope`), so another turn's idle ends nothing and a
//! turn too quick to be seen busy still ends it; the run ends as the tab says that turn ended (done, failed before it
//! started, stopped), and a held or lost answer is asked again after a growing pause, so stock's idle that comes before
//! the boundary's own `agent_end` never strands it. A stop aborts that token's turn alone. When the run ends, however
//! it ends (done, failed, stopped, timed out, the port gone), the core keeps its hold until the tab's boundary released
//! the scope for that token, which it does only at that turn's terminal end. A schedule marked as a Look around that is
//! no longer the bot's current one wakes nothing.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinHandle;

use super::activity::{Activity, ActivityKind, Outcome};
use super::{Runtime, runtime_of};
use crate::agent::{HarnessCapability, RequiredCapabilities, TurnPermissionScope};
use crate::agentctl::journal::mail_outbox::{OutboxMail, WAKE_SCOPE_FIELD, WAKE_UNSCOPED};
use crate::agentctl::rules::mail::{Mail, MailDelivery, MailKind, mail_details, mail_text};
use crate::agentctl::service::fail::{Fail, R};
use crate::agentctl::service::host::{Deadline, HostState};
use crate::agentctl::service::turn_scope::{ScopeAsk, ScopeRelease, ScopedTurn, TurnEnd};
use crate::agentctl::service::types::{LOOK_AROUND_ROUTINE, LOOK_PROMPT_OPENING};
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
    /// A Look around: it ends only when the tab says the turn of its token ended (`follow_scope`), never on an idle.
    scoped: bool,
    /// A Look around's wait for its turn is over (`wake_turn_start_ms`): a tab that does not answer fails it.
    deadline: bool,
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

/// A fresh token for one scoped run; none when the system's random source fails (never a predictable one).
fn scope_token(random: impl FnOnce(&mut [u8]) -> std::io::Result<()>) -> R<String> {
    let mut bytes = [0u8; 16];
    random(&mut bytes).map_err(|error| {
        Fail::other(format!(
            "The Look around did not start: no token could be made for its scope ({error})."
        ))
    })?;
    Ok(crate::hex(&bytes))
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
        // with the chat's own permissions. One not stamped as one is still known by the Look around's own prompt.
        let stamped = routine.filter(|routine| routine.kind == LOOK_AROUND_ROUTINE);
        let stale = match stamped {
            Some(routine) => look
                .as_ref()
                .is_none_or(|bot| routine.bot.as_deref() != Some(bot.id.as_str())),
            None => look.is_none() && text.trim_start().starts_with(LOOK_PROMPT_OPENING),
        };
        if stale {
            return Err(refused(
                "This Look around is no longer its bot's: nothing was sent. Turn the bot's Look around on again to \
                 schedule it anew."
                    .to_owned(),
                "stale_look_around",
            ));
        }
        // Saved before schedules were marked (every save marks an ordinary one, `NORMAL_ROUTINE`) and into a bot's home
        // chat: it may be an old Look around, so it never runs there with the chat's own permissions. The bot's memory
        // upkeep and connectors are marked ordinary by the launch's stamp; until it ran, one that starts on an event
        // (a connector's ask, never a Look around's clock) is known as ordinary by the schedule as stored. Any other
        // is saved again to run.
        let unmarked = schedule_id.filter(|id| {
            !id.is_empty()
                && routine.is_none()
                && look.is_none()
                && !self
                    .control
                    .bots()
                    .schedules_file()
                    .ok()
                    .and_then(|file| crate::schedules::starts_on_event(&file, id))
                    .unwrap_or(false)
        });
        if let Some(id) = unmarked
            && let Some(bot) = self.control.bots().all().iter().find(|bot| {
                bot.home.as_deref() == Some(session_path) && bot.tidy.as_deref() != Some(id)
            })
        {
            return Err(refused(
                format!(
                    "This schedule wakes the home chat of the bot {} and was saved before Momo marked what a schedule \
                     is for, so it may be an old Look around: nothing was sent. Save it again to run it as an \
                     ordinary schedule.",
                    bot.name
                ),
                "unmarked_bot_wake",
            ));
        }
        // A Look around runs only where Momo can hold it to reading: refused before anything is reached or sent.
        let read_only = RequiredCapabilities::none().with(HarnessCapability::ReadOnlyLookAround);
        if let Some(bot) = &look {
            let backend = bot.backend
                .or_else(|| owner_of(&self.host().state(), session_path).and_then(|tab| tab.backend))
                .or_else(|| {
                    let profile = self.control.bots().profile()?.to_owned();
                    let accounts = crate::accounts::AccountRegistry::load_accounts_readonly(&profile);
                    let roles = crate::accounts::AccountRegistry::load_orchestration_readonly(&profile);
                    bot.effective_backend(
                        crate::tools::selected_agent_backend(profile.to_str()?),
                        &accounts,
                        Some(&roles),
                    )
                })
                .ok_or_else(|| refused(
                    format!("The Look around of the bot {} needs an enabled backend for read_only_look_around.", bot.name),
                    crate::agent::CapabilityGap::CODE,
                ))?;
            if let Err(gap) = crate::agent::registry::preflight(
                backend,
                &read_only,
                crate::agent::registry::DEFAULT_PREFERENCE_ORDER
                    .iter()
                    .copied(),
            ) {
                return Err(refused(
                    format!(
                        "The Look around of the bot {} did not start: {}",
                        bot.name,
                        gap.message()
                    ),
                    crate::agent::CapabilityGap::CODE,
                ));
            }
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
                    scoped: look.is_some(),
                    deadline: false,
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
            // Said in so many words, so the outbox sends it again (an older build's unmarked one may be a Look around).
            details[WAKE_SCOPE_FIELD] = json!(WAKE_UNSCOPED);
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
                // A Look around asks its tab how its own turn stands; unanswered from now on, it fails.
                let scoped = match me.rt().wakes.get_mut(&run) {
                    Some(wake) if wake.scoped => {
                        wake.deadline = true;
                        true
                    }
                    _ => false,
                };
                if scoped {
                    me.follow_scope(&run);
                    return;
                }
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
        let token = scope_token(crate::sys::random)?;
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

    /// Stops the run: the exit code a stopped run reports goes to main, and with it who held the session, whether its
    /// turn had started and a Look around's token, so main can abort that turn: a Look around's by its token alone
    /// (`agent_turn_scope` `stop`), which the tab aborts only while that token's turn is admitted or runs, never a turn
    /// that came after it. A Look around's scope stays held until that turn ended.
    pub fn wake_stop(&self, run_id: &str) -> (Option<String>, bool, Option<String>) {
        let state = self.host().state();
        let (path, started, token) = {
            let rt = self.rt();
            match rt.wakes.get(run_id) {
                Some(wake) => (
                    Some(wake.session_path.clone()),
                    wake.started,
                    wake.scope.clone(),
                ),
                None => (None, false, None),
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
        (holder, started, token)
    }

    /// Ends run `run_id`: main is told how. A Look around's scope is released by its token, not dropped here.
    fn finish_wake(&self, run_id: &str, code: Option<i64>, error: Option<String>) {
        self.finish_wake_with(run_id, code, error, false);
    }

    /// Ends run `run_id`; `released`: the tab said it holds nothing for the run's token any more, so the core's hold
    /// goes now instead of after another ask.
    fn finish_wake_with(
        &self,
        run_id: &str,
        code: Option<i64>,
        error: Option<String>,
        released: bool,
    ) {
        let Some(wake) = self.rt().wakes.remove(run_id) else {
            return;
        };
        if released {
            self.control.unscope_turn(&wake.session_path, run_id);
        } else {
            self.release_scope(run_id, &wake);
        }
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

    /// Asks the tab of the Look around `run` how the turn of its token stands, and ends the run only on that answer,
    /// with how the tab says that turn ended (`scoped_end`), never an idle's outcome. An idle of another turn, or a
    /// turn that goes on, ends nothing; held or unanswered, it is asked again (`reconcile_scope`) until it ended, and
    /// past its wait for a turn (`Wake::deadline`) an unanswered one fails.
    fn follow_scope(self: &Arc<Self>, run: &str) {
        let (current, me) = (self.clone(), self.clone());
        let (asked_run, settled_run) = (run.to_owned(), run.to_owned());
        self.control.reconcile_scope(
            format!("run:{run}"),
            move || {
                let rt = current.rt();
                let wake = rt.wakes.get(&asked_run)?;
                // Not yet held: the start is still on its way and ends the run itself if it fails.
                Some((wake.tab_id.clone()?, wake.scope.clone()?))
            },
            move |(_, token), answer| {
                let deadline = match me.rt().wakes.get(&settled_run) {
                    Some(wake) if wake.scope.as_deref() == Some(token.as_str()) => wake.deadline,
                    _ => return true,
                };
                let run = settled_run.as_str();
                match answer {
                    ScopeAsk::Released { end } => {
                        let (code, error) = me.scoped_end(run, end);
                        me.finish_wake_with(run, code, error, true);
                    }
                    ScopeAsk::Gone => me.finish_wake(
                        run,
                        None,
                        Some("The session's tab closed before its turn ended".into()),
                    ),
                    ScopeAsk::Unanswered if deadline => me.finish_wake(
                        run,
                        None,
                        Some("The Look around's chat did not say how its turn went".into()),
                    ),
                    ScopeAsk::Held | ScopeAsk::Unanswered => return false,
                }
                true
            },
        );
    }

    /// The exit code and error the Look around `run` gets from how its tab says its turn ended: none kept (it never
    /// ran there) fails it, a stop is a stop, a turn that failed before it started fails it.
    fn scoped_end(&self, run: &str, end: Option<TurnEnd>) -> (Option<i64>, Option<String>) {
        match end {
            None => (
                None,
                Some("The Look around's turn did not run in its chat".into()),
            ),
            Some(TurnEnd::Stopped) => {
                (self.rt().wakes.get(run).map(|wake| wake.stopped_code), None)
            }
            Some(TurnEnd::Failed { error }) => (
                None,
                Some(match error {
                    Some(error) => {
                        format!("The Look around's turn failed before it started: {error}")
                    }
                    None => "The Look around's turn failed before it started".into(),
                }),
            ),
            Some(TurnEnd::Ended { stop_reason, error }) => self.ended_by(
                run,
                Outcome {
                    stop_reason,
                    error_message: error,
                },
            ),
        }
    }

    /// The exit code and error a turn that ended with `outcome` gives run `run`.
    fn ended_by(&self, run: &str, outcome: Outcome) -> (Option<i64>, Option<String>) {
        match outcome.stop_reason.as_deref() {
            Some("aborted") => (self.rt().wakes.get(run).map(|wake| wake.stopped_code), None),
            Some("error") => (
                None,
                Some(
                    outcome
                        .error_message
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| "The turn ended with an error".into()),
                ),
            ),
            _ => (Some(0), None),
        }
    }

    /// A tab's activity, as every run waiting for its turn watches it.
    pub(super) fn wake_activity(self: &Arc<Self>, activity: &Activity) {
        // A scope waiting for its release is asked again once the tab is between turns, and goes with a closed tab.
        for run in self.control.scope_releases_on(&activity.tab_id) {
            match activity.kind {
                ActivityKind::Released => self.control.scope_released(&run),
                ActivityKind::Idle => self.control.try_release_scope(&run),
                _ => {}
            }
        }
        let (runs, scoped): (Vec<String>, Vec<String>) = {
            let state = self.host().state();
            let mut rt = self.rt();
            if rt.wakes.is_empty() {
                return;
            }
            let (mut runs, mut scoped) = (Vec::new(), Vec::new());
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
                match activity.kind {
                    ActivityKind::Released => runs.push(run.clone()),
                    // A Look around follows its own turn by its token: any idle of its tab is a question, not an end.
                    ActivityKind::Idle if wake.scoped => scoped.push(run.clone()),
                    ActivityKind::Idle if wake.started || wake.delivered => runs.push(run.clone()),
                    _ => {}
                }
            }
            (runs, scoped)
        };
        for run in scoped {
            self.follow_scope(&run);
        }
        for run in runs {
            if activity.kind == ActivityKind::Released {
                self.finish_wake(
                    &run,
                    None,
                    Some("The session's tab closed before its turn ended".into()),
                );
                continue;
            }
            let (code, error) = self.ended_by(&run, activity.outcome.clone().unwrap_or_default());
            self.finish_wake(&run, code, error);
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

/// `agentRuntime.wakeStop {port, runId}` → `{holder, started, token}`. Done as its line is read, after the activity
/// before it.
fn wake_stop_call(call: &Call) -> Result<Reply, Fault> {
    let params: StopParams = call.params()?;
    let (holder, started, token) = runtime_of(params.port)?.wake_stop(&params.run_id);
    Reply::json(&json!({ "holder": holder, "started": started, "token": token }))
}

pub fn register(registry: &mut Registry) {
    registry.add("agentRuntime.wake", |call| Box::pin(wake_call(call)));
    registry.add("agentRuntime.wakeStop", |call| {
        at_once(wake_stop_call(&call))
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_look_around_gets_no_token_when_the_system_random_source_fails() {
        let failed = super::scope_token(|_| Err(std::io::Error::other("no entropy"))).unwrap_err();
        assert!(
            failed.message().contains("no token"),
            "{}",
            failed.message()
        );
        let made = super::scope_token(|bytes| {
            bytes.fill(0xab);
            Ok(())
        })
        .unwrap();
        assert_eq!(made, "ab".repeat(16));
    }
}
