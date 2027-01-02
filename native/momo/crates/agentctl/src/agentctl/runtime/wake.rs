//! A session's own wake-up (`momo_schedule` with `target: "self"`, run by `ScheduleService`): the schedule's prompt
//! reaches that session as a mail that starts a turn, through the outbox like every report (an omp that misses it
//! gets it again). Main reaches the session (`reach`: an asleep tab is started, a session no tab holds is opened in a
//! background tab of the front window, a failure fails the run); the core keeps the mail, hands it to the tab and then
//! follows the turn it started (or the one it joined): the run ends when that turn ends, with the turn's error if it
//! failed; a tab closed meanwhile, or no turn within `wake_turn_start_ms`, fails it. Main is told with `wakeDone`.
//!
//! Item follow-ups instead go directly to the open local chat, never through reach or the outbox.
//!
//! A bot's memory upkeep (the wake of its `memory_tidy` schedule into its home chat) runs read-only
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
//! the scope for that token, which it does only at that turn's terminal end. A schedule marked as a memory upkeep run that is
//! no longer the bot's current one wakes nothing.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::task::JoinHandle;

use super::activity::{Activity, ActivityKind, Outcome};
use super::{Runtime, runtime_of};
use crate::agent::{HarnessCapability, TurnPermissionScope};
use crate::agentctl::journal::mail_outbox::{OutboxMail, WAKE_SCOPE_FIELD, WAKE_UNSCOPED};
use crate::agentctl::journal::rooms::GroupOrigin;
use crate::agentctl::rules::mail::{Mail, MailDelivery, mail_details, mail_text};
use crate::agentctl::service::fail::{Fail, R};
use crate::agentctl::service::host::{Deadline, HostState, for_session};
use crate::agentctl::service::turn_scope::{ScopeAsk, ScopeRelease, ScopedTurn, TurnEnd};
use crate::agentctl::service::types::MEMORY_ROUTINE;
use crate::agentctl::trace::{Decision, Schedule};
use crate::server::{Call, Fault, Registry, Reply, at_once};

/// A run waiting for the turn its wake-up mail starts.
pub struct Wake {
    /// A room wake belongs to its own receipt, never to the next idle of the original chat.
    group: Option<GroupOrigin>,
    session_path: String,
    started: bool,
    /// After the delivery any `idle` ends the turn the mail started or joined: a turn that starts and ends within one
    /// event batch is announced as `idle` alone, with no `busy` before it.
    delivered: bool,
    tab_id: Option<String>,
    /// The exit code a stopped run reports (`SUPERVISOR_STOPPED_CODE`).
    stopped_code: i64,
    timer: Option<JoinHandle<()>>,
    /// The run holds its session to a turn scope (memory upkeep): the token its release carries. Set before the tab
    /// is asked, so whatever happens next ends in a release.
    scope: Option<String>,
    /// A scoped run: it ends only when the tab says the turn of its token ended (`follow_scope`), never on an idle.
    scoped: bool,
    /// A scoped run's wait for its turn is over (`wake_turn_start_ms`): a tab that does not answer fails it.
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
    /// The schedule that woke the session: a bot's memory upkeep one runs read-only.
    #[serde(default)]
    schedule_id: Option<String>,
    /// What the schedule itself says it is (`ScheduleDraft.routine`, written by the core when it made it).
    #[serde(default)]
    routine: Option<WakeMark>,
}

#[derive(Deserialize)]
struct WakeMark {
    #[serde(default, rename = "groupOrigin")]
    group_origin: Option<GroupOrigin>,
    #[serde(flatten)]
    routine: WakeRoutine,
    #[serde(default, rename = "followUp")]
    follow_up: Option<crate::schedules::FollowUp>,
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
            "Memory upkeep did not start: no token could be made for its scope ({error})."
        ))
    })?;
    Ok(crate::hex(&bytes))
}

/// How long a memory upkeep run waits for its home chat's tab and for the tab to take its scope.
const UPKEEP_SCOPE_MS: u64 = 30_000;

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
    #[cfg(test)]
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
        self.deliver_wake(
            run_id,
            session_path,
            from_title,
            text,
            stopped_code,
            schedule_id,
            routine,
            None,
        )
        .await
    }

    /// The room owns delivery, retry and publication. Waiting on a receipt also
    /// handles a queued question and a replacement thread after a restart.
    async fn group_wake(self: &Arc<Self>, params: &WakeParams, group: &GroupOrigin) -> R<bool> {
        let run = params.run_id.clone();
        let event = format!("schedule-{run}");
        if !self
            .control
            .group_followup(group, &event, &params.text)
            .await?
        {
            return Ok(false);
        }
        let runtime = Arc::downgrade(self);
        let wait = Duration::from_millis(self.config.wake_turn_start_ms);
        let origin = group.clone();
        let mut rt = self.rt();
        let timer = tokio::spawn(async move {
            let mut delay = Duration::from_millis(250);
            let deadline = tokio::time::Instant::now() + wait;
            loop {
                let Some(me) = runtime.upgrade() else { return };
                if me.host().port().is_closed() {
                    return;
                }
                match me.control.group_followup_pending(&origin, &event).await {
                    Ok(Some(false)) if tokio::time::Instant::now() >= deadline => {
                        let _ = me.control.stop_group_followup(&origin, &event).await;
                        me.finish_wake(
                            &run,
                            None,
                            Some("No group turn started on the wake-up within 2 minutes".into()),
                        );
                        return;
                    }
                    Ok(Some(_)) => {
                        drop(me);
                        tokio::time::sleep(delay).await;
                        delay = (delay * 2).min(Duration::from_secs(5));
                    }
                    Ok(None) => {
                        me.finish_wake(&run, Some(0), None);
                        return;
                    }
                    Err(error) => {
                        me.finish_wake(&run, None, Some(error.message()));
                        return;
                    }
                }
            }
        });
        rt.wakes.insert(
            params.run_id.clone(),
            Wake {
                group: Some(group.clone()),
                session_path: params.session_path.clone(),
                started: false,
                delivered: true,
                tab_id: None,
                stopped_code: params.stopped_code,
                timer: Some(timer),
                scope: None,
                scoped: false,
                deadline: false,
            },
        );
        Ok(true)
    }

    fn follow_up_tab(&self, link: &crate::schedules::FollowUp, session: &str) -> R<String> {
        let state = self.host().state();
        let denied =
            || Fail::Tool("The follow-up chat is closed, deleted or no longer permitted.".into());
        let tab = owner_of(&state, session).ok_or_else(denied)?;
        if !state.enabled
            || !state.manage_enabled
            || !tab.status.is_up()
            || self.control.turn_scope_of(tab).is_some()
            || state.deleted_at_path(session, None).is_some()
            || state.deleted_local_id(session).is_some()
            || crate::sessions::deleted::mutating(session, None)
            || crate::sessions::deleted::has_of(session, None, tab.backend)
        {
            return Err(denied());
        }
        {
            let bots = self.control.bots();
            let bot = bots.of_session(session).ok_or_else(denied)?;
            if bot.id != link.bot
                || bot.paused
                || bot.moving.is_some()
                || bot
                    .chat_pins
                    .iter()
                    .any(|pin| pin.path == session && state.deleted_local_id(&pin.id).is_some())
                || bot.held_chat(&state, session) != Some(tab.tab_id.as_str())
            {
                return Err(denied());
            }
        }
        if !self
            .control
            .items()
            .get(&link.item)
            .is_some_and(|item| link.current(item, session, self.control.now()))
        {
            return Err(Fail::Tool(
                "The waiting item changed, was resolved or is snoozed.".into(),
            ));
        }
        Ok(tab.tab_id.clone())
    }

    /// Only the final check may authorize delivery to the initially selected tab.
    fn follow_up_delivery(
        &self,
        link: &crate::schedules::FollowUp,
        session: &str,
        expected: Option<&str>,
    ) -> R<String> {
        let target = self.follow_up_tab(link, session);
        let approved = target.as_deref().is_ok_and(|tab| Some(tab) == expected);
        self.control.trace_decision(|| Decision::Schedule {
            outcome: if approved {
                Schedule::Fired
            } else {
                Schedule::RevalidationFailed
            },
        });
        if approved {
            target
        } else {
            Err(Fail::Tool(
                "The follow-up target changed before delivery.".into(),
            ))
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn deliver_wake(
        self: &Arc<Self>,
        run_id: &str,
        session_path: &str,
        from_title: &str,
        text: &str,
        stopped_code: i64,
        schedule_id: Option<&str>,
        routine: Option<&WakeRoutine>,
        follow_up: Option<&crate::schedules::FollowUp>,
    ) -> R<()> {
        // A paused bot is woken by nothing: the run fails with the same words a send to it gets.
        if let Some(name) = self.control.paused_bot_of(session_path) {
            return Err(Fail::Tool(format!("The bot {name} is paused")));
        }
        // Only host-stamped, current system wakes may run upkeep. Reject a stale home or a retired
        // routine even if a launch was already queued before the schedule journal was migrated.
        let upkeep = match routine {
            Some(mark) if mark.kind == MEMORY_ROUTINE => {
                let bot = self
                    .control
                    .bots()
                    .all()
                    .iter()
                    .find(|bot| {
                        Some(bot.id.as_str()) == mark.bot.as_deref()
                            && bot.home.as_deref() == Some(session_path)
                            && schedule_id == Some(crate::schedules::upkeep_id(&bot.id).as_str())
                            && !bot.paused
                            && bot.moving.is_none()
                    })
                    .cloned()
                    .ok_or_else(|| {
                        refused(
                            "This memory upkeep run is no longer current.".into(),
                            "stale_upkeep",
                        )
                    })?;
                Some(bot)
            }
            Some(mark) if mark.kind != crate::agentctl::service::types::NORMAL_ROUTINE => {
                return Err(refused(
                    "This routine is no longer available.".into(),
                    "retired_routine",
                ));
            }
            _ => None,
        };
        // Keep the legacy safety boundary. An old unmarked timer could have been edited after
        // creation. It cannot acquire ordinary chat permissions merely by upgrading the app.
        if routine.is_none()
            && let Some(id) = schedule_id.filter(|id| !id.is_empty())
        {
            let bots = self.control.bots();
            if bots
                .all()
                .iter()
                .any(|bot| bot.home.as_deref() == Some(session_path))
                && !bots
                    .schedules_file()
                    .ok()
                    .and_then(|file| crate::schedules::starts_on_event(&file, id))
                    .unwrap_or(false)
            {
                return Err(refused(
                    "Save this older schedule again to let it wake a bot's home chat.".into(),
                    "unmarked_bot_wake",
                ));
            }
        }
        let text = if upkeep.is_some() {
            crate::agentctl::service::work::TIDY_PROMPT
        } else {
            text
        };
        // Check the backend before reaching a tab. Only the core may write changes.
        if let Some(bot) = &upkeep {
            self.control
                .upkeep_backend(bot, Some(session_path))?
                .ok_or_else(|| {
                    refused(
                        format!(
                            "Memory upkeep for {} needs an enabled backend for memory_upkeep.",
                            bot.name
                        ),
                        crate::agent::CapabilityGap::CODE,
                    )
                })?;
        }
        // Item follow-ups may never restore a tab or enter the retry outbox.
        if let Some(link) = follow_up {
            let file = self.control.bots().schedules_file();
            if !file.is_ok_and(|file| {
                crate::schedules::claim_follow_up(
                    &file,
                    schedule_id.unwrap_or_default(),
                    run_id,
                    session_path,
                    link,
                )
            }) {
                return Err(Fail::Tool(
                    "This follow-up is no longer active or has already fired.".into(),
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
                    group: None,
                    session_path: session_path.to_owned(),
                    started: owner.is_some_and(|tab| tab.busy),
                    delivered: false,
                    tab_id: owner.map(|tab| tab.tab_id.clone()),
                    stopped_code,
                    timer: None,
                    scope: None,
                    scoped: upkeep.is_some(),
                    deadline: false,
                },
            );
        }
        let reached = if let Some(link) = follow_up {
            self.follow_up_tab(link, session_path)
                .inspect_err(|_| {
                    self.control.trace_decision(|| Decision::Schedule {
                        outcome: Schedule::RevalidationFailed,
                    })
                })
                .map(Some)
        } else {
            self.host().reach(session_path).await
        };
        let existing = match reached {
            Ok(tab) => tab,
            Err(error) => {
                if let Some(wake) = self.rt().wakes.remove(run_id) {
                    wake.cancel();
                }
                return Err(error);
            }
        };
        // A newly restored holder can receive the note and finish a short
        // turn before the next host snapshot includes its session.
        if let Some(tab) = &existing
            && let Some(wake) = self.rt().wakes.get_mut(run_id)
        {
            wake.tab_id = Some(tab.clone());
        }
        let mail = Mail::wake(
            run_id,
            from_title,
            existing.as_deref().unwrap_or(""),
            text,
            self.control.now(),
        );
        let id = mail.id.clone();
        let (content, mut details) = (mail_text(&mail), mail_details(&mail));
        if let Some(bot) = &upkeep {
            // The scope and the wake-up reach the tab together, or neither does.
            details["turnScope"] = json!(TurnPermissionScope::MemoryUpkeep.name());
            if let Err(error) = self
                .scope_upkeep(run_id, session_path, bot, &content, &details)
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
            // Said in so many words, so the outbox sends it again (older unmarked wakes may be unsafe to replay).
            details[WAKE_SCOPE_FIELD] = json!(WAKE_UNSCOPED);
            let delivery = MailDelivery {
                trigger_turn: true,
                aside: true,
            };
            if let Some(link) = follow_up {
                details["itemSession"] = json!(session_path);
                let sent = match self.follow_up_delivery(link, session_path, existing.as_deref()) {
                    Ok(tab) => {
                        let pin = self.host().pin_at(&tab, session_path, None);
                        for_session(
                            pin,
                            self.host().send_mail(&tab, &content, &details, delivery),
                        )
                        .await
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = sent {
                    if let Some(wake) = self.rt().wakes.remove(run_id) {
                        wake.cancel();
                    }
                    return Err(error);
                }
            } else {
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
                    // `reach` answered for this session. Refused once the tab went on in another one, it stays in the
                    // outbox until a tab holds this one again.
                    let pin = self.host().pin_at(&tab, session_path, None);
                    tokio::spawn(async move {
                        let sent = me.host().send_mail(&tab, &content, &details, delivery);
                        if let Ok(Some(answer)) = for_session(pin, sent).await
                            && answer.duplicate
                            && answer.journaled
                            && let Some(outbox) = outbox
                        {
                            outbox.settle(&id);
                        }
                    });
                }
            }
        }
        let state = self.host().state();
        let owner = owner_of(&state, session_path);
        let timer = {
            let (me, run) = (self.clone(), run_id.to_owned());
            let wait = Duration::from_millis(self.config.wake_turn_start_ms);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                // A memory upkeep run asks its tab how its own turn stands; unanswered from now on, it fails.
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

    /// Holds the home chat `session_path` of `bot` to its memory upkeep's scope for run `run_id` and starts the turn:
    /// the core's control-tool boundary first, under a fresh token, then the tab's boundary with the wake-up in one
    /// step (`agent_turn_scope` `start`), which refuses a chat in a turn. Fails when the chat runs a turn now, its tab
    /// does not come up, its backend cannot take the scope or the tab refused; the caller then releases the token.
    async fn scope_upkeep(
        &self,
        run_id: &str,
        session_path: &str,
        bot: &crate::agentctl::journal::bots::BotRecord,
        content: &str,
        details: &serde_json::Value,
    ) -> R<String> {
        let tab = self
            .host()
            .wait_for(Some(UPKEEP_SCOPE_MS), |state| {
                owner_of(state, session_path)
                    .filter(|tab| tab.status.is_up())
                    .cloned()
            })
            .await
            .ok_or_else(|| {
                Fail::Tool(format!(
                    "Memory upkeep for {} did not start: its home chat did not open.",
                    bot.name
                ))
            })?;
        if tab.busy {
            return Err(refused(
                format!(
                    "Memory upkeep for {} did not start: its home chat is in a turn, which memory upkeep never joins.",
                    bot.name
                ),
                "busy",
            ));
        }
        let backend = tab.backend.unwrap_or(crate::agent::BackendId::Omp);
        if !backend.supports(HarnessCapability::MemoryUpkeep) {
            return Err(refused(
                format!(
                    "Memory upkeep for {} did not start: {} cannot hold a turn to memory_upkeep.",
                    bot.name,
                    crate::agent::backend_display_name(backend)
                ),
                crate::agent::CapabilityGap::CODE,
            ));
        }
        let scope = TurnPermissionScope::MemoryUpkeep;
        let token = scope_token(crate::sys::random)?;
        {
            // Marked before the tab is asked: an answer lost or late still ends in a release of this token.
            let mut rt = self.rt();
            let Some(wake) = rt.wakes.get_mut(run_id) else {
                return Err(Fail::other("Memory upkeep was stopped before it started."));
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
        let start = json!({
            "type": "agent_turn_scope",
            "action": "start",
            "scope": scope.name(),
            "bot": bot.id,
            "token": token,
            "content": content,
            "details": details,
        });
        let answer = for_session(
            tab.pin(),
            self.host()
                .command(&tab.tab_id, &start, Deadline::Ms(UPKEEP_SCOPE_MS)),
        )
        .await?;
        if !answer.success {
            return Err(refused(
                format!(
                    "Memory upkeep for {} did not start: its chat could not be held to reading ({}).",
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
    /// turn had started and a scoped run's token, so main can abort that turn: a scoped run's by its token alone
    /// (`agent_turn_scope` `stop`), which the tab aborts only while that token's turn is admitted or runs, never a turn
    /// that came after it. A scoped run's scope stays held until that turn ended.
    pub fn wake_stop(&self, run_id: &str) -> (Option<String>, bool, Option<String>) {
        let group = self
            .rt()
            .wakes
            .get(run_id)
            .and_then(|wake| wake.group.clone().map(|group| (group, wake.stopped_code)));
        if let Some((origin, code)) = group {
            let control = self.control.clone();
            let event = format!("schedule-{run_id}");
            tokio::spawn(async move {
                if let Err(error) = control.stop_group_followup(&origin, &event).await {
                    eprintln!("momo: could not stop group schedule: {}", error.message());
                }
            });
            self.finish_wake(run_id, Some(code), None);
            return (None, false, None);
        }
        let state = self.host().state();
        let (path, tab, started, token) = {
            let rt = self.rt();
            match rt.wakes.get(run_id) {
                Some(wake) => (
                    Some(wake.session_path.clone()),
                    wake.tab_id.clone(),
                    wake.started,
                    wake.scope.clone(),
                ),
                None => (None, None, false, None),
            }
        };
        // A chat that just moved to another account keeps its tab while main's state still names the path it left.
        let holder = path
            .as_deref()
            .and_then(|path| owner_of(&state, path))
            .map(|tab| tab.tab_id.clone())
            .or(tab);
        let code = self.rt().wakes.get(run_id).map(|wake| wake.stopped_code);
        if let Some(code) = code {
            self.finish_wake(run_id, Some(code), None);
        }
        (holder, started, token)
    }

    /// The chat at `old` moved to another account or backend and lives at `new` (`promote_local_session`): a routine
    /// run waking it follows, so its tab is still found for a stop and for the end of its turn.
    pub fn promote_session(&self, old: &str, new: &str) {
        for wake in self.rt().wakes.values_mut() {
            if wake.session_path == old {
                new.clone_into(&mut wake.session_path);
            }
        }
    }

    /// Ends run `run_id`: main is told how. A scoped run's scope is released by its token, not dropped here.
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

    /// Asks the tab of the memory upkeep `run` how the turn of its token stands, and ends the run only on that answer,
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
                        Some("The upkeep run's chat did not say how its turn went".into()),
                    ),
                    ScopeAsk::Held | ScopeAsk::Unanswered => return false,
                }
                true
            },
        );
    }

    /// The exit code and error the memory upkeep `run` gets from how its tab says its turn ended: none kept (it never
    /// ran there) fails it, a stop is a stop, a turn that failed before it started fails it.
    fn scoped_end(&self, run: &str, end: Option<TurnEnd>) -> (Option<i64>, Option<String>) {
        match end {
            None => (
                None,
                Some("The upkeep run's turn did not run in its chat".into()),
            ),
            Some(TurnEnd::Stopped) => {
                (self.rt().wakes.get(run).map(|wake| wake.stopped_code), None)
            }
            Some(TurnEnd::Failed { error }) => (
                None,
                Some(match error {
                    Some(error) => {
                        format!("The upkeep run's turn failed before it started: {error}")
                    }
                    None => "The upkeep run's turn failed before it started".into(),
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
                if wake.group.is_some() {
                    continue;
                }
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
                    // A memory upkeep run follows its own turn by its token: any idle of its tab is a question, not an end.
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
    let mut params: WakeParams = call.params()?;
    let runtime = runtime_of(params.port)?;
    // Item waits retain their direct, single-use delivery and permission checks.
    if let Some(mark) = &params.routine
        && mark.routine.kind == crate::agentctl::service::types::NORMAL_ROUTINE
        && mark.follow_up.is_none()
        && let Some(group) = &mark.group_origin
    {
        if runtime
            .group_wake(&params, group)
            .await
            .map_err(|e| super::fault_of(&e))?
        {
            return Reply::json(&());
        }
        params.session_path = runtime
            .control
            .group_home(group)
            .map_err(|e| super::fault_of(&e))?;
    }
    match runtime
        .deliver_wake(
            &params.run_id,
            &params.session_path,
            &params.from_title,
            &params.text,
            params.stopped_code,
            params.schedule_id.as_deref(),
            params.routine.as_ref().map(|mark| &mark.routine),
            params
                .routine
                .as_ref()
                .and_then(|mark| mark.follow_up.as_ref()),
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
    use serde_json::json;
    #[test]
    fn memory_upkeep_gets_no_token_when_the_system_random_source_fails() {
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

    #[tokio::test]
    async fn item_follow_up_requires_a_live_authorized_local_chat_without_a_tombstone() {
        use crate::agentctl::{
            journal::{bots::BotRecord, items::ItemRecord},
            service::Files,
        };
        let path = "/s/follow-up.jsonl";
        let state = json!({"enabled":true,"manageEnabled":true,"tabs":[{"tabId":"tab","status":"ready","sessionPath":path,"cwd":"/w"}]});
        let (control, runtime, _) =
            super::super::tests::rig(89749, state.clone(), Files::default(), |_, _| {
                panic!("must not restore a session")
            });
        control.bots().add(BotRecord {
            id: "bot".into(),
            home: Some(path.into()),
            folder: "/w".into(),
            ..Default::default()
        });
        let row = control
            .items()
            .add(ItemRecord {
                id: "i".into(),
                bot: "bot".into(),
                session: path.into(),
                status: "waiting".into(),
                ..Default::default()
            })
            .unwrap();
        let link = crate::schedules::FollowUp::bind(&row);
        assert_eq!(runtime.follow_up_tab(&link, path).unwrap(), "tab");
        control.enable_decision_trace();
        assert_eq!(
            runtime
                .follow_up_delivery(&link, path, Some("tab"))
                .unwrap(),
            "tab"
        );
        assert!(
            runtime
                .follow_up_delivery(&link, path, Some("changed"))
                .is_err()
        );
        assert_eq!(
            serde_json::to_value(control.decision_trace_since(0)).unwrap(),
            json!([
                {"sequence":1,"event":"schedule","outcome":"fired"},
                {"sequence":2,"event":"schedule","outcome":"revalidationFailed"}
            ])
        );
        for (i, (field, value)) in [
            ("deleted", json!({"byPath":[{"path":path,"at":1}]})),
            ("enabled", json!(false)),
            ("manageEnabled", json!(false)),
            ("tabs", json!([])),
        ]
        .into_iter()
        .enumerate()
        {
            let mut denied = state.clone();
            denied[field] = value;
            crate::ports::apply_state(control.host.port(), i as u64 + 1, &denied.to_string())
                .unwrap();
            assert!(
                runtime
                    .follow_up_delivery(&link, path, Some("tab"))
                    .is_err(),
                "{field}"
            );
            let after = i as u64 + 2;
            assert_eq!(
                serde_json::to_value(control.decision_trace_since(after)).unwrap(),
                json!([{"sequence":after+1,"event":"schedule","outcome":"revalidationFailed"}])
            );
        }
        crate::ports::apply_state(control.host.port(), 10, &state.to_string()).unwrap();
        control
            .bots()
            .change("bot", |bot| bot.paused = true)
            .unwrap();
        assert!(runtime.follow_up_tab(&link, path).is_err());
        control.host.port().close();
    }
}
