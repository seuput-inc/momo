//! The Schedules service as `momo_schedule` sees it. Each request goes to the local open
//! schedules engine or to the paired host that owns the schedule.

use serde_json::{Value, json};

use super::AgentControl;
use super::fail::{Fail, R};
use super::host::Host;
use super::types::{Schedule, ScheduleDraft, ScheduleRow, ScheduleRun, SchedulesState};

/// `field` is absent, present but empty after trimming, or present and nonempty.
pub(super) fn action_issues(
    action: &str,
    field: impl Fn(&str) -> Option<bool>,
    mut issue: impl FnMut(&str),
) {
    let has = |key| field(key).is_some();
    let filled = |key| field(key) == Some(true);
    let starts = [
        "every_minutes",
        "daily_at",
        "cron",
        "at",
        "in_minutes",
        "on",
    ]
    .into_iter()
    .filter(|&key| has(key))
    .count();
    if has("item")
        && (action != "create"
            || !filled("target")
            || !(has("on") || has("at") || has("in_minutes"))
            || has("precheck"))
    {
        issue("item needs create with target self and on, at or in_minutes, without precheck");
    }
    if has("days") && !has("daily_at") {
        issue("days goes with daily_at");
    }
    if (has("by") || has("within_minutes")) && !has("on") {
        issue("by and within_minutes go with on");
    }
    if has("by") && has("within_minutes") {
        issue("take one of by or within_minutes");
    }
    if has("results_to") && has("target") {
        issue("results_to is for a fresh run: it takes no target");
    }
    if action == "create" {
        if !filled("name") {
            issue("create needs name");
        }
        if !filled("prompt") {
            issue("create needs prompt");
        }
        if starts != 1 {
            issue(
                "create needs exactly one of every_minutes, daily_at, cron, at, in_minutes or on",
            );
        }
        if has("target") {
            if has("folder") {
                issue("target self wakes this session: it takes no folder");
            }
            if has("model") {
                issue("target self wakes this session: it takes no model");
            }
            if has("device") {
                issue("target self wakes this session on this computer: it takes no device");
            }
        }
    } else {
        if action != "list" && !filled("id") {
            issue(&format!("{action} needs id"));
        }
        if action == "update" && starts > 1 {
            issue(
                "update takes at most one of every_minutes, daily_at, cron, at, in_minutes or on",
            );
        }
        if action != "update"
            && (starts > 0
                || ["name", "prompt", "model", "target", "thinking"]
                    .into_iter()
                    .any(filled)
                || ["precheck", "results_to", "by", "within_minutes", "worktree"]
                    .into_iter()
                    .any(has))
        {
            issue(&format!("{action} takes only id (and device)"));
        }
    }
}

/// The Schedules service of this computer (`device` None) or of a paired host.
pub struct ScheduleSource<'a> {
    host: &'a Host,
    device: Option<String>,
}

fn row_of(state: &SchedulesState, schedule: &Schedule) -> ScheduleRow {
    ScheduleRow {
        id: schedule.id.clone(),
        name: schedule.draft.name.clone(),
        frequency: schedule.draft.frequency.clone(),
        cwd: schedule.draft.cwd.clone(),
        enabled: schedule.draft.enabled,
        next_run: state.next_runs.get(&schedule.id).cloned().flatten(),
        last_status: state
            .runs
            .iter()
            .find(|run| run.schedule_id == schedule.id)
            .map(|run| run.status.clone()),
        wakes: schedule.draft.wake_session.is_some(),
        group_origin: schedule
            .draft
            .routine
            .as_ref()
            .and_then(|mark| mark.group_origin.clone()),
    }
}

/// The draft a save sends for `after`. A save that leaves a field out keeps what the schedule has, so one the change
/// took away goes as null.
pub(crate) fn edited(before: &ScheduleDraft, after: &ScheduleDraft) -> Value {
    let mut draft = json!(after);
    for (name, removed) in [
        (
            "precheck",
            before.precheck.is_some() && after.precheck.is_none(),
        ),
        (
            "thinking",
            before.thinking.is_some() && after.thinking.is_none(),
        ),
    ] {
        if removed {
            draft[name] = Value::Null;
        }
    }
    draft
}

impl ScheduleSource<'_> {
    async fn command(&self, request: serde_json::Value) -> R<SchedulesState> {
        self.host
            .schedules_command(self.device.as_deref(), &request)
            .await
    }

    pub async fn list(&self) -> R<Vec<ScheduleRow>> {
        let state = self.command(json!({ "action": "get" })).await?;
        Ok(state
            .schedules
            .iter()
            .map(|schedule| row_of(&state, schedule))
            .collect())
    }

    /// Every saved schedule with its draft (`wakeSession` included), as the service holds it.
    pub async fn schedules(&self) -> R<Vec<Schedule>> {
        Ok(self.command(json!({ "action": "get" })).await?.schedules)
    }

    /// The whole Schedules state (paused, schedules, runs, nextRuns) on this computer.
    pub async fn state(&self) -> R<SchedulesState> {
        self.command(json!({ "action": "get" })).await
    }

    /// A paired host from before `devicePrechecks` drops a precheck without a word, and its runs would start unchecked.
    pub async fn takes_precheck(&self) -> R<()> {
        if self.device.is_some() && !self.state().await?.device_prechecks {
            return super::fail::fail(
                "That computer's Momo cannot take a precheck from here yet. Update Momo on it, then try again.",
            );
        }
        Ok(())
    }

    /// The id comes from the save itself: a diff against an earlier read would hand a concurrent create's schedule to
    /// this caller.
    pub async fn save(&self, draft: &ScheduleDraft) -> R<ScheduleRow> {
        let created = self
            .host
            .schedules_create(self.device.as_deref(), draft)
            .await?;
        match created
            .state
            .schedules
            .iter()
            .find(|schedule| schedule.id == created.id)
        {
            Some(made) => Ok(row_of(&created.state, made)),
            None => Err(Fail::other("The schedule was not saved.")),
        }
    }

    pub async fn remove(&self, id: &str) -> R<()> {
        self.remove_for(id, None).await
    }

    /// Removes `id`. When `caller_session` is set, the schedule engine skips aborting the active run if it is a wake
    /// running inside that same session (preventing a routine turn from self-aborting on `momo_schedule cancel`).
    pub async fn remove_for(&self, id: &str, caller_session: Option<&str>) -> R<()> {
        let mut request = json!({ "action": "delete", "id": id });
        if let Some(session) = caller_session.filter(|session| !session.is_empty()) {
            request["callerSession"] = json!(session);
        }
        self.command(request).await?;
        Ok(())
    }

    /// Saves `change` of the schedule's stored draft (a webhook keeps its key); fails with the service's reason.
    pub async fn update(
        &self,
        id: &str,
        change: impl FnOnce(ScheduleDraft) -> ScheduleDraft,
    ) -> R<ScheduleRow> {
        let state = self.command(json!({ "action": "get" })).await?;
        let Some(before) = state
            .schedules
            .into_iter()
            .find(|schedule| schedule.id == id)
        else {
            return Err(Fail::other("The schedule is gone."));
        };
        let draft = edited(&before.draft, &change(before.draft.clone()));
        let state = self
            .command(json!({ "action": "save", "id": id, "draft": draft }))
            .await?;
        match state.schedules.iter().find(|schedule| schedule.id == id) {
            Some(saved) => Ok(row_of(&state, saved)),
            None => Err(Fail::other("The schedule is gone.")),
        }
    }

    pub async fn set_enabled(&self, id: &str, enabled: bool) -> R<ScheduleRow> {
        let state = self
            .command(json!({ "action": "setEnabled", "id": id, "enabled": enabled }))
            .await?;
        match state.schedules.iter().find(|schedule| schedule.id == id) {
            Some(saved) => Ok(row_of(&state, saved)),
            None => Err(Fail::other("The schedule is gone.")),
        }
    }

    /// A test run now; fails when it already runs.
    pub async fn run_now(&self, id: &str) -> R<()> {
        self.command(json!({ "action": "runNow", "id": id }))
            .await?;
        Ok(())
    }

    /// Its kept runs, newest first.
    pub async fn runs(&self, id: &str) -> R<Vec<ScheduleRun>> {
        let state = self.command(json!({ "action": "get" })).await?;
        Ok(state
            .runs
            .into_iter()
            .filter(|run| run.schedule_id == id)
            .collect())
    }
}

impl AgentControl {
    /// `host.schedules(device)`: None where there is no Schedules service (this computer's, or the paired host's).
    pub fn schedule_source(&self, device: Option<&str>) -> Option<ScheduleSource<'_>> {
        self.host
            .state()
            .has_schedules(device)
            .then(|| ScheduleSource {
                host: &self.host,
                device: device.map(str::to_owned),
            })
    }
}

#[cfg(test)]
#[tokio::test]
async fn paired_schedule_uses_only_the_requested_host_even_when_it_refuses() {
    use super::host::{Caps, Services};
    use super::tests::{asked_with, message_tab, port_for, rig_with_port};

    for refusal in [None, Some("unsupported"), Some("remote_blocked")] {
        let (control, asked) = rig_with_port(
            port_for(json!({
                "manageEnabled": true, "scheduleDevices": ["", "b"],
                "devices": [{"id":"b","name":"PC-B","state":"online"}],
                "tabs": [message_tab("caller")]
            })),
            Caps {
                services: Services::PeerOverride,
                ..Default::default()
            },
            &Default::default(),
            Default::default(),
            move |method, args| {
                if method != "peerRequestOverride" || args["device"] != "b" {
                    return Err("wrong schedule service".into());
                }
                match args["method"].as_str() {
                    Some("host.schedules.command") if refusal == Some("unsupported") => {
                        Err("[unsupported] old host".into())
                    }
                    Some("host.schedules.command") => Ok(json!({"schedules":[]})),
                    Some("host.schedules.create") if refusal == Some("remote_blocked") => {
                        Err("[remote_blocked] permission withdrawn".into())
                    }
                    Some("host.schedules.create") => {
                        let mut row = args["params"]["draft"].clone();
                        row["id"] = json!("created");
                        Ok(json!({"id":"created","state":{"schedules":[row]}}))
                    }
                    _ => Err("unexpected request".into()),
                }
            },
        );
        let args = serde_json::from_value(json!({
            "action":"create", "device":"PC-B", "name":"nightly",
            "prompt":"Say OK.", "every_minutes":60, "folder":"/project"
        }))
        .unwrap();
        let out = control.schedule(&control.host.state().tabs[0], args).await;
        control.host.port().close();
        match refusal {
            Some(code) => assert!(out.unwrap_err().has_code(code)),
            None => assert!(out.unwrap().contains("in /project on PC-B; id created;")),
        }
        let calls = asked_with(&asked, "peerRequestOverride");
        assert_eq!(
            calls.len(),
            if refusal == Some("unsupported") { 1 } else { 2 }
        );
        assert_eq!(calls[0]["params"]["request"], json!({"action":"get"}));
        if let Some(create) = calls.get(1) {
            assert_eq!(create["params"]["draft"]["autoApprove"], false);
        }
        assert!(asked_with(&asked, "schedules.create").is_empty());
    }
}
