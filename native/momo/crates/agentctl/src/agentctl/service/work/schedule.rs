//! `momo_schedule` and its frequency options.

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use super::super::js::len16;
use super::super::schedules::ScheduleSource;
use super::super::text::{SESSION_PREFIX_MIN, schedule_runs_text, schedule_state, webhook_line};
use super::super::types::{
    ControlDevice, ControlTab, ScheduleArgs, ScheduleDraft, ScheduleEvent, ScheduleFrequency,
    ScheduleOn, ScheduleResultsTo,
};
use super::super::wrap::{AGENT_SCHEDULE_PREFIX, describe_frequency};
use crate::agentctl::journal::rooms::GroupOrigin;

/// `path.startsWith("/") || /^[A-Za-z]:[\\/]/.test(path)`.
pub(super) fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || (bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes.get(2).is_some_and(|c| matches!(c, b'\\' | b'/')))
}

/// `precheck`: None when the call names none, `Some(None)` when it names an empty one (an update removing it).
async fn precheck_of(
    args: &ScheduleArgs,
    source: &ScheduleSource<'_>,
) -> R<Option<Option<String>>> {
    let Some(command) = args.precheck.as_deref().map(str::trim) else {
        return Ok(None);
    };
    source.takes_precheck().await?;
    Ok(Some(Some(command.to_owned()).filter(|c| !c.is_empty())))
}

/// `results_to`: where a fresh run's answer goes (this session as a note).
fn results_to_of(
    caller: &ControlTab,
    args: &ScheduleArgs,
    device: Option<&ControlDevice>,
) -> R<Option<ScheduleResultsTo>> {
    let Some(to) = args.results_to.as_deref() else {
        return Ok(None);
    };
    if args.target.is_some() {
        return fail(
            "results_to is for a fresh run; a run with target already answers in that session.",
        );
    }
    match to {
        "self" => {
            // A session file is a path on this computer only.
            if device.is_some() || caller.device.is_some() {
                return fail(
                    "results_to \"self\" works only for this computer's schedules, from a session on this computer.",
                );
            }
            match caller
                .session_path
                .as_deref()
                .filter(|path| !path.is_empty())
            {
                Some(path) => Ok(Some(ScheduleResultsTo::Session {
                    session: path.to_owned(),
                })),
                None => fail(
                    "This session has no saved file yet, so no answer can come back to it. Try again after its first message.",
                ),
            }
        }
        other => fail(format!("results_to is \"self\", not \"{other}\".")),
    }
}

fn absolute(path: &str, what: &str) -> R<String> {
    if !is_absolute(path) {
        return fail(format!("{what} must be an absolute path."));
    }
    Ok(path.to_owned())
}

impl AgentControl {
    fn schedule_origin(&self, caller: &ControlTab) -> Option<GroupOrigin> {
        if caller.device.is_some() || caller.viewing || caller.agent_worker {
            return None;
        }
        let bot = self.bot_of_folder(&caller.cwd)?;
        self.item_origin(caller, &bot.id)
    }

    /// A fresh run carries only its own result. The named session is the old, private
    /// destination and must never be read back and copied into a room.
    pub async fn schedule_result(&self, origin: &GroupOrigin, run: &str, note: &str) -> R<()> {
        if !self
            .group_followup(origin, &format!("schedule-{run}"), note)
            .await?
        {
            let home = self.group_home(origin)?;
            self.note_session(&home, note).await;
        }
        Ok(())
    }

    pub(crate) fn group_home(&self, origin: &GroupOrigin) -> R<String> {
        let bot = self.bot_by_id(&origin.bot)?;
        Self::message_home(&bot).map(str::to_owned)
    }

    /// `momo_schedule`: create, list, change or cancel the runs an agent put on the Schedules service of a device
    /// (a timer, once, or an event), test one now and read its run history. Only agent-made ones can be changed.
    pub async fn schedule(&self, caller: &ControlTab, args: ScheduleArgs) -> R<String> {
        // Default: the device the caller's own session runs on, so its folder is a path there.
        let mut device: Option<ControlDevice>;
        // `bot:<name>`: a wake of that bot's home chat on this computer, in its folder, with its model.
        let bot = match args
            .target
            .as_deref()
            .and_then(|target| target.strip_prefix("bot:"))
        {
            Some(name) => Some(self.bot_named(name)?),
            None => None,
        };
        if args.target.as_deref() == Some("self") {
            if let Some(own) = &caller.device {
                return fail(format!(
                    "This session runs on {}: a session wakes itself only on the computer it runs on, and only from that computer's own app.",
                    caller.device_name.as_deref().unwrap_or(own)
                ));
            }
            device = None;
        } else if bot.is_some() {
            device = None;
        } else if let Some(wanted) = &args.device {
            device = self.device(wanted)?;
        } else if let Some(own) = &caller.device {
            let found = self.host.state().device(own).cloned();
            match found {
                Some(found) => device = Some(found),
                None => {
                    return fail(format!(
                        "{} is no longer a paired device.",
                        caller.device_name.as_deref().unwrap_or(own)
                    ));
                }
            }
        } else {
            device = None;
        }
        if let Some(named) = device.take() {
            device = Some(self.reach(named).await?);
        }
        let where_ = match &device {
            Some(device) => format!("on {}", device.name),
            None => "on this computer".to_owned(),
        };
        let device_id = device.as_ref().map(|device| device.id.as_str());
        let Some(source) = self.schedule_source(device_id) else {
            return fail(format!("Scheduled runs are not available {where_}."));
        };
        let rows = source.list().await?;
        if args.action == "list" {
            if rows.is_empty() {
                return Ok(format!("No scheduled runs {where_}."));
            }
            let mut lines = vec![format!("Scheduled runs {where_}:")];
            for row in &rows {
                lines.push(format!(
                    "- {} “{}” {}{}; {}{}{}{}",
                    row.id,
                    row.name,
                    describe_frequency(&row.frequency),
                    if row.wakes {
                        String::new()
                    } else {
                        format!(" in {}", row.cwd)
                    },
                    schedule_state(row),
                    match row.last_status.as_deref() {
                        Some(status) if !status.is_empty() => format!("; last run {status}"),
                        _ => String::new(),
                    },
                    if row.wakes { "; wakes a session" } else { "" },
                    if row.name.starts_with(AGENT_SCHEDULE_PREFIX) {
                        " [made by an agent: you can change it]"
                    } else {
                        " [the user's own: leave it]"
                    }
                ));
            }
            return Ok(lines.join("\n"));
        }
        let device_arg = match &device {
            Some(device) => format!(
                ",\"device\":{}",
                serde_json::to_string(&device.name).unwrap_or_default()
            ),
            None => String::new(),
        };
        if args.action != "create" {
            let id = args.id.clone().unwrap_or_default();
            let row = rows
                .iter()
                .find(|entry| entry.id == id)
                .or_else(|| {
                    rows.iter()
                        .find(|entry| len16(&id) >= SESSION_PREFIX_MIN && entry.id.starts_with(&id))
                })
                .cloned();
            let Some(row) = row else {
                return fail(format!(
                    "No scheduled run \"{id}\" {where_}. momo_schedule {{\"action\":\"list\"{device_arg}}} shows them."
                ));
            };
            if args.action == "runs" {
                return Ok(schedule_runs_text(&row, &source.runs(&row.id).await?));
            }
            if !row.name.starts_with(AGENT_SCHEDULE_PREFIX) {
                return fail(format!(
                    "“{}” is the user's own schedule; only the user changes it (Settings › Schedules).",
                    row.name
                ));
            }
            match args.action.as_str() {
                "cancel" => {
                    let caller_session = (row.wakes && device.is_none() && caller.device.is_none())
                        .then_some(caller.session_path.as_deref())
                        .flatten();
                    source.remove_for(&row.id, caller_session).await?;
                    return Ok(format!("Cancelled “{}” {where_}.", row.name));
                }
                "pause" | "resume" => {
                    let resume = args.action == "resume";
                    let changed = source.set_enabled(&row.id, resume).await?;
                    return Ok(format!(
                        "{} “{}” {where_}; {}.",
                        if resume { "Resumed" } else { "Paused" },
                        changed.name,
                        schedule_state(&changed)
                    ));
                }
                "run" => {
                    source.run_now(&row.id).await?;
                    return Ok(format!(
                        "Started a test run of “{}” {where_}. momo_schedule {{\"action\":\"runs\",\"id\":\"{}\"{device_arg}}} shows how it ends.",
                        row.name, row.id
                    ));
                }
                "update" => {
                    // A private edit may contain a new prompt. It cannot silently acquire
                    // a public destination by reusing the id of a room's schedule.
                    if let Some(saved) = &row.group_origin
                        && (device.is_some()
                            || self.schedule_origin(caller).is_none()
                            || self.group_chat(saved) != caller.session_path)
                    {
                        return fail("Update this group schedule from its own room.");
                    }
                    let frequency = self.frequency_of(caller, &args, device.as_ref())?;
                    let name = args.name.clone().filter(|name| !name.is_empty());
                    let prompt = args.prompt.clone().filter(|prompt| !prompt.is_empty());
                    let model = args.model.clone().filter(|model| !model.is_empty());
                    // Empty removes a thinking level; absent keeps it.
                    let thinking = args.thinking.clone();
                    let worktree = args.worktree;
                    let precheck = precheck_of(&args, &source).await?;
                    let results_to = results_to_of(caller, &args, device.as_ref())?;
                    // A precheck is a command the schedule's computer runs: the user allows each one, whatever else is allowed.
                    if let Some(Some(command)) = &precheck {
                        let shown = row
                            .name
                            .strip_prefix(AGENT_SCHEDULE_PREFIX)
                            .unwrap_or(&row.name);
                        let when = describe_frequency(&row.frequency);
                        let folder = match &device {
                            Some(device) => format!("{} ({})", row.cwd, device.name),
                            None => row.cwd.clone(),
                        };
                        if !self
                            .confirm_schedule(caller, shown, &when, &folder, Some(command))
                            .await?
                        {
                            return Ok(
                                "The user declined the precheck. Do not ask again unless they tell you to."
                                    .to_owned(),
                            );
                        }
                    }
                    let changed = source
                        .update(&row.id, move |mut draft: ScheduleDraft| {
                            if let Some(precheck) = precheck {
                                draft.precheck = precheck;
                            }
                            if let Some(results_to) = results_to {
                                draft.results_to = Some(results_to);
                            }
                            if let Some(name) = name {
                                draft.name = format!("{AGENT_SCHEDULE_PREFIX}{name}");
                            }
                            if let Some(prompt) = prompt {
                                draft.prompt = prompt;
                            }
                            if let Some(model) = model {
                                draft.model = Some(model);
                            }
                            if let Some(thinking) = thinking {
                                draft.thinking = Some(thinking).filter(|level| !level.is_empty());
                            }
                            if let Some(worktree) = worktree {
                                draft.worktree = Some(worktree);
                            }
                            if let Some(frequency) = frequency {
                                draft.frequency = frequency;
                                draft.enabled = true;
                            }
                            draft
                        })
                        .await?;
                    return Ok(format!(
                        "Updated “{}” {where_}: {}; {}.{}",
                        changed.name,
                        describe_frequency(&changed.frequency),
                        schedule_state(&changed),
                        webhook_line(&changed)
                    ));
                }
                _ => {}
            }
        }
        let frequency = self.frequency_of(caller, &args, device.as_ref())?;
        let Some(frequency) = frequency else {
            return fail(
                "create needs exactly one of every_minutes, daily_at, cron, at, in_minutes or on.",
            );
        };
        // The caller's folder is a path on its own device; another device needs its folder named.
        if bot.is_none()
            && args.folder.as_deref().is_none_or(str::is_empty)
            && device_id != caller.device.as_deref()
        {
            return fail(format!(
                "folder is required: name an absolute folder {where_}."
            ));
        }
        let cwd = match &bot {
            Some(bot) => bot.folder.clone(),
            None => args.folder.clone().unwrap_or_else(|| caller.cwd.clone()),
        };
        if !is_absolute(&cwd) {
            return fail("folder must be an absolute path.");
        }
        // This is the host of the bot, even when the group itself lives on a paired
        // computer. An explicitly named different bot still wakes its own private Home.
        let group = if device.is_none() {
            self.schedule_origin(caller)
                .filter(|origin| bot.as_ref().is_none_or(|target| target.id == origin.bot))
        } else {
            None
        };
        // A wake-up goes to the caller's own session file, which is a path on this computer only.
        let mut wake_session: Option<String> = None;
        if bot.is_some() && group.is_some() {
            wake_session = caller.session_path.clone();
        } else if let Some(bot) = &bot {
            match &bot.home {
                Some(home) => wake_session = Some(home.clone()),
                None => {
                    return fail(format!(
                        "The bot {} has no home chat yet, so nothing can wake it: open a session in {} first.",
                        bot.name, bot.folder
                    ));
                }
            }
        } else if args.target.as_deref() == Some("self") {
            match caller
                .session_path
                .as_deref()
                .filter(|path| !path.is_empty())
            {
                Some(path) => wake_session = Some(path.to_owned()),
                None => {
                    return fail(
                        "This session has no saved file yet, so it cannot wake itself. Try again after its first message.",
                    );
                }
            }
        }
        let follow_up = if let Some(key) = &args.item {
            if args.target.as_deref() != Some("self") || caller.device.is_some() {
                return fail("An item follow-up needs target self in its local bot chat.");
            }
            let session = wake_session.as_deref().unwrap_or_default();
            let bot =
                self.bots().of_session(session).cloned().ok_or_else(|| {
                    Fail::other("Only a bot chat can schedule an item follow-up.")
                })?;
            let items = self.items();
            let item = items.write_address(&bot.id, key).map_err(Fail::Tool)?;
            if item.session != session || item.status != "waiting" {
                return fail("Choose a waiting item belonging to this chat.");
            }
            Some(crate::schedules::FollowUp::bind(item))
        } else {
            None
        };
        let room_schedule = group.is_some();
        let routine = (room_schedule || follow_up.is_some()).then_some(
            super::super::types::ScheduleRoutine {
                kind: super::super::types::NORMAL_ROUTINE.into(),
                bot: String::new(),
                follow_up,
                group_origin: group,
            },
        );
        let name = format!(
            "{AGENT_SCHEDULE_PREFIX}{}",
            args.name.as_deref().unwrap_or("")
        );
        let precheck = precheck_of(&args, &source).await?.flatten();
        let results_to = results_to_of(caller, &args, device.as_ref())?;
        // A bot's own fresh-run automation answers in its home chat, which draws the answer as a run result card
        // (Orca's `bot-automation-result-note.ts`), unless the bot named where its answer goes.
        let results_to = match results_to {
            None if wake_session.is_none() && room_schedule => caller
                .session_path
                .clone()
                .map(|session| ScheduleResultsTo::Session { session }),
            None if wake_session.is_none() && device.is_none() && caller.device.is_none() => self
                .bot_of_folder(&caller.cwd)
                .or_else(|| self.bot_of_folder(&cwd))
                .and_then(|bot| bot.home)
                .map(|session| ScheduleResultsTo::Session { session }),
            given => given,
        };
        if !self.host.state().manage_enabled || precheck.is_some() {
            let folder = match &device {
                Some(device) => format!("{cwd} ({})", device.name),
                None => cwd.clone(),
            };
            let when = describe_frequency(&frequency);
            if !self
                .confirm_schedule(
                    caller,
                    args.name.as_deref().unwrap_or(""),
                    &when,
                    &folder,
                    precheck.as_deref(),
                )
                .await?
            {
                return Ok(
                    "The user declined the schedule. Do not ask again unless they tell you to."
                        .to_owned(),
                );
            }
        }
        let row = source
            .save(&ScheduleDraft {
                name,
                prompt: args.prompt.clone().unwrap_or_default(),
                cwd: cwd.clone(),
                frequency: frequency.clone(),
                model: args
                    .model
                    .clone()
                    .or_else(|| bot.as_ref().and_then(|bot| bot.model.clone())),
                // A bot's routine carries its permissions (a wake runs in the bot's chat and ignores both).
                auto_approve: bot.as_ref().is_some_and(|bot| bot.auto_approve),
                enabled: true,
                wake_session: wake_session.clone(),
                precheck,
                results_to,
                thinking: args.thinking.clone().filter(|level| !level.is_empty()),
                worktree: args.worktree.filter(|worktree| *worktree),
                routine,
            })
            .await?;
        let when = describe_frequency(&row.frequency);
        let start = |word: &str| {
            if matches!(row.frequency, ScheduleFrequency::Event { .. }) {
                "it waits for its event".to_owned()
            } else {
                format!("next {word} {}", row.next_run.as_deref().unwrap_or("—"))
            }
        };
        if args.item.is_some() {
            return Ok(format!(
                "Scheduled one follow-up {when} in this open chat if the item is still waiting. Id {}.",
                row.id
            ));
        }
        if wake_session.is_some() {
            return Ok(format!(
                "Scheduled “{}” {when}: it wakes this session with the prompt, opening it in the background if no tab holds it; id {}; {}. It runs only while Momo is open on this computer; the owner sees it in Settings › Schedules with its runs. {}{}",
                row.name,
                row.id,
                start("wake"),
                if matches!(frequency, ScheduleFrequency::Once { .. }) {
                    "It is deleted once its run ends, whether it succeeded, failed or was stopped."
                        .to_owned()
                } else {
                    format!(
                        "Cancel it when you no longer need it with momo_schedule {{\"action\":\"cancel\",\"id\":\"{}\"}}.",
                        row.id
                    )
                },
                webhook_line(&row)
            ));
        }
        Ok(format!(
            "Scheduled “{}” {when} in {cwd} {where_}; id {}; {}. It runs only while Momo is open {where_}, never with auto-approve; cancel it with momo_schedule {{\"action\":\"cancel\",\"id\":\"{}\"{device_arg}}}.{}",
            row.name,
            row.id,
            start("run"),
            row.id,
            webhook_line(&row)
        ))
    }

    /// `#frequencyOf`: the one start `args` names, or None when it names none (an update that keeps the timing).
    fn frequency_of(
        &self,
        caller: &ControlTab,
        args: &ScheduleArgs,
        device: Option<&ControlDevice>,
    ) -> R<Option<ScheduleFrequency>> {
        if let Some(minutes) = args.every_minutes {
            return Ok(Some(ScheduleFrequency::Interval { minutes }));
        }
        if let Some(expr) = &args.cron {
            return Ok(Some(ScheduleFrequency::Cron {
                expr: expr.trim().to_owned(),
            }));
        }
        if let Some(time) = &args.daily_at {
            let mut days = args.days.clone().unwrap_or_default();
            days.sort_unstable();
            days.dedup();
            return Ok(Some(ScheduleFrequency::Daily {
                time: time.clone(),
                days,
            }));
        }
        if let Some(at) = &args.at {
            let Some(ms) = crate::schedules::rules::date_parse(at, &crate::schedules::rules::Local)
            else {
                return Err(Fail::other("Invalid time value"));
            };
            return Ok(Some(ScheduleFrequency::Once {
                at: crate::schedules::rules::iso(ms),
            }));
        }
        if let Some(minutes) = args.in_minutes {
            return Ok(Some(ScheduleFrequency::Once {
                at: crate::schedules::rules::iso((self.now() + minutes * 60_000.0) as i64),
            }));
        }
        let by = match (&args.by, args.within_minutes) {
            (Some(by), _) => {
                let Some(ms) =
                    crate::schedules::rules::date_parse(by, &crate::schedules::rules::Local)
                else {
                    return Err(Fail::other("Invalid time value"));
                };
                Some(crate::schedules::rules::iso(ms))
            }
            (None, Some(minutes)) => Some(crate::schedules::rules::iso(
                (self.now() + minutes * 60_000.0) as i64,
            )),
            (None, None) => None,
        };
        let Some(on) = &args.on else {
            if by.is_some() {
                return fail("by and within_minutes go with on: a wait for an event.");
            }
            return Ok(None);
        };
        let event = match on {
            // The service makes the key; the sender's secret is set from Settings, never by an agent.
            ScheduleOn::Webhook {
                filter,
                contains,
                pick,
            } => ScheduleEvent::Webhook {
                key: String::new(),
                filter: filter.clone(),
                contains: contains.clone().filter(|text| !text.is_empty()),
                pick: pick.clone().filter(|paths| !paths.is_empty()),
                previous_key: None,
                signed_by: None,
            },
            ScheduleOn::Github {
                repo,
                events,
                from,
                contains,
                label,
            } => ScheduleEvent::Github {
                repo: repo.clone(),
                events: events.clone(),
                from: from.clone().filter(|logins| !logins.is_empty()),
                contains: contains.clone().filter(|text| !text.is_empty()),
                label: label.clone().filter(|text| !text.is_empty()),
                ask: None,
                run: None,
                conclusion: None,
            },
            ScheduleOn::Files { path } => ScheduleEvent::Files {
                path: absolute(path, "on.path")?,
            },
            ScheduleOn::Git { repo, branch } => {
                // The caller's folder is a path on its own device only.
                let named = repo.as_deref().filter(|repo| !repo.is_empty());
                if named.is_none()
                    && device.map(|device| device.id.as_str()) != caller.device.as_deref()
                {
                    return fail("on.repo is required on another device.");
                }
                let repo = repo.clone().unwrap_or_else(|| caller.cwd.clone());
                ScheduleEvent::Git {
                    repo: absolute(&repo, "on.repo")?,
                    branch: branch.clone(),
                }
            }
            ScheduleOn::Session { events, folder } => ScheduleEvent::Session {
                events: events.clone(),
                folder: folder.clone().filter(|folder| !folder.is_empty()),
            },
            ScheduleOn::Email {
                account,
                from,
                subject,
                to,
            } => ScheduleEvent::Email {
                account: account.clone(),
                from: from.clone().filter(|text| !text.is_empty()),
                subject: subject.clone().filter(|text| !text.is_empty()),
                to: to.clone().filter(|text| !text.is_empty()),
            },
            ScheduleOn::Calendar { url, lead_minutes } => ScheduleEvent::Calendar {
                url: url.clone(),
                lead_minutes: lead_minutes.unwrap_or(10),
            },
        };
        Ok(Some(ScheduleFrequency::Event {
            event: Box::new(event),
            by,
        }))
    }

    /// The card a new schedule raises while "Let agents manage other sessions" is off, and every precheck raises:
    /// whether the user allows it.
    async fn confirm_schedule(
        &self,
        caller: &ControlTab,
        name: &str,
        when: &str,
        folder: &str,
        precheck: Option<&str>,
    ) -> R<bool> {
        let state = self.host.state();
        let caller_name = if caller.title.is_empty() {
            "—"
        } else {
            caller.title.as_str()
        };
        let mut params = vec![
            ("caller", caller_name),
            ("name", name),
            ("when", when),
            ("folder", folder),
        ];
        let message = match precheck {
            Some(command) => {
                params.push(("command", command));
                state.text("schedulePrecheckMessage", &params)
            }
            None => state.text("scheduleMessage", &params),
        };
        self.host
            .confirm(&caller.tab_id, &state.text("scheduleTitle", &[]), &message)
            .await
    }
}
