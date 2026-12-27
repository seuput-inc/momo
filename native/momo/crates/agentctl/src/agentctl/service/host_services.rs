//! Services the desktop already runs in this process. The standalone parity rigs can supply
//! all answers on a port, or replace the schedule engine and the paired transport.
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json, value::RawValue};
use std::time::Duration;

use super::{
    AgentMessage, BranchEvidence, BranchFacts, Fail, Host, HostState, LandingFacts, R,
    ScheduleCreated, ScheduleDraft, SchedulesState, StoredSession, WorktreeRef,
};
use crate::git::{branches, project::default_git_runner, run::Git};
use crate::remote::devices::host_call;
use crate::server::{Fault, Scope};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Services {
    Desktop,
    PeerOverride,
    #[default]
    Port,
}

/// GIT_REQUEST_TIMEOUT_MS in the paired protocol.
const GIT_TIMEOUT: Option<u64> = Some(300_000);

fn failed(fault: Fault) -> Fail {
    Fail::Other {
        message: fault.message,
        code: (fault.code != "port_error").then(|| fault.code.into_owned()),
    }
}

fn decode<T: DeserializeOwned>(method: &str, reply: Value) -> R<T> {
    serde_json::from_value(reply).map_err(|error| invalid(method, error))
}

fn invalid(method: &str, error: serde_json::Error) -> Fail {
    Fail::Other {
        message: format!("{method}: main answered {error}"),
        code: Some("port_answer".into()),
    }
}

async fn local_git() -> R<Git> {
    let runner = default_git_runner()
        .await
        .ok_or_else(|| Fail::other("git is not installed or not on PATH"))?;
    Ok(Git::new(runner, Scope::detached()))
}

impl HostState {
    fn profile_file(&self) -> R<&str> {
        self.prefs_file
            .as_deref()
            .ok_or_else(|| Fail::other("Preferences are not available here."))
    }

    fn profile_dir(&self) -> R<&std::path::Path> {
        std::path::Path::new(self.profile_file()?)
            .parent()
            .ok_or_else(|| Fail::other("Schedules are not available here."))
    }
}

impl Host {
    pub(in crate::agentctl::service) fn native_services(&self) -> bool {
        self.caps.services != Services::Port
    }

    pub(crate) async fn peer<T: DeserializeOwned>(
        &self,
        device: &str,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> R<T> {
        let reply = if self.caps.services != Services::Desktop {
            let mut args = json!({"device": device, "method": method, "params": params});
            if let Some(ms) = timeout_ms {
                args["timeoutMs"] = ms.into();
            }
            self.ask("peerRequestOverride", args).await?
        } else {
            host_call::page_request(device, method, params, timeout_ms)
                .await
                .map_err(failed)?
        };
        decode(method, reply)
    }

    pub(crate) async fn peer_items(
        &self,
        profile: Option<&std::path::Path>,
        device: &str,
        params: Value,
        refresh: Option<host_call::FeedRefresh>,
    ) -> R<Value> {
        if self.caps.services != Services::Desktop {
            return self
                .peer(device, host_call::ITEMS_QUERY, params, None)
                .await;
        }
        let profile = profile.ok_or_else(|| Fail::other("Bots are not available yet"))?;
        host_call::page_items(profile, device, params, refresh)
            .await
            .map_err(failed)
    }

    /// Both opening and rotating use the bound desktop's stock worker. Never retry a failed
    /// create through another transport, as it may already have minted the journal.
    pub(crate) async fn stock_home<T: DeserializeOwned>(&self, cwd: &str, list: bool) -> R<T> {
        let mut params = json!({"cwd":cwd});
        if !self.native_services() {
            return self
                .ask(
                    if list {
                        "bots.stockHomes"
                    } else {
                        "bots.createHome"
                    },
                    params,
                )
                .await;
        }
        if list {
            params["list"] = Value::Bool(true);
        }
        let (host, events) =
            crate::stock::desktop().ok_or_else(|| Fail::other("Stock helper stopped"))?;
        let answer = crate::stock::request_in_process(
            &events,
            host,
            "sessions.botHome",
            &params,
            Duration::from_secs(30),
        )
        .await
        .map_err(|fault| Fail::other(fault.message))?;
        decode("sessions.botHome", answer)
    }

    pub(crate) async fn item_host_ready(&self, device: &str) -> R<bool> {
        if !self.native_services() {
            return self.ask("itemHostReady", json!({"device":device})).await;
        }
        self.peer::<Value>(device, "host.item.fence", json!({}), None)
            .await
            .map(|value| value == 1)
    }

    /// Keep the local visibility check on the session index. A remote transcript is always
    /// read on its own host, including a review's raw turn-edits replay.
    pub(crate) async fn stored_messages_raw(&self, session: &StoredSession) -> R<Box<RawValue>> {
        if self.native_services()
            && let Some(device) = session.device.as_deref()
        {
            let messages: Value = self
                .peer(
                    device,
                    "sessions.messages",
                    json!({"sessionPath":session.path}),
                    None,
                )
                .await?;
            return serde_json::value::to_raw_value(&messages)
                .map_err(|error| invalid("storedMessages", error));
        }
        Ok(self
            .port
            .ask_raw("storedMessages", &json!({"session": session}))
            .await?)
    }

    pub async fn stored_messages(&self, session: &StoredSession) -> R<Vec<AgentMessage>> {
        let raw = self.stored_messages_raw(session).await?;
        serde_json::from_str(raw.get()).map_err(|error| invalid("storedMessages", error))
    }

    /// A restored session may have its folder but no Momo worktree binding. Only use a
    /// checkout Git registers as linked, with a live branch, for read-only comparison.
    pub(in crate::agentctl::service) async fn linked_checkout(
        &self,
        cwd: &str,
        device: Option<&str>,
    ) -> Option<WorktreeRef> {
        if !self.native_services() || device.is_some() || !std::path::Path::new(cwd).is_absolute() {
            return None;
        }
        let git = local_git().await.ok()?;
        let root = crate::git::read::repo_root(&git, cwd).await.ok()??;
        let (base_cwd, path) = crate::git::worktree::registered_linked(&git, &root)
            .await
            .ok()?;
        let branch = git
            .text(&path, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .await
            .ok()?;
        Some(WorktreeRef {
            path,
            branch: branch.trim().to_owned(),
            base_cwd,
        })
    }

    pub async fn branch_facts(
        &self,
        worktree: &WorktreeRef,
        device: Option<&str>,
    ) -> R<BranchFacts> {
        if !self.native_services() {
            return self
                .ask("branchFacts", json!({"worktree":worktree,"device":device}))
                .await;
        }
        if let Some(device) = device {
            return self
                .peer(
                    device,
                    "host.git.facts",
                    json!({"worktree":worktree}),
                    GIT_TIMEOUT,
                )
                .await;
        }
        branches::facts(&local_git().await?, worktree)
            .await
            .map_err(failed)
    }

    pub async fn review_facts(
        &self,
        pass: &branches::ReviewPass,
        parent: Option<&branches::ReviewParent>,
        worktree: &WorktreeRef,
        device: Option<&str>,
    ) -> R<branches::ReviewFacts> {
        if !self.native_services() || device.is_some() {
            return self.branch_facts(worktree, device).await.map(Into::into);
        }
        pass.read(&local_git().await?, worktree, parent)
            .await
            .map_err(failed)
    }

    pub async fn branch_evidence(
        &self,
        worktree: &WorktreeRef,
        diff_chars: usize,
        device: Option<&str>,
    ) -> R<BranchEvidence> {
        if !self.native_services() {
            return self
                .ask(
                    "branchEvidence",
                    json!({"worktree":worktree,"diffChars":diff_chars,"device":device}),
                )
                .await;
        }
        if let Some(device) = device {
            return self
                .peer(
                    device,
                    "host.git.evidence",
                    json!({"worktree":worktree,"diffChars":diff_chars}),
                    GIT_TIMEOUT,
                )
                .await;
        }
        let evidence = branches::evidence(&local_git().await?, worktree, diff_chars)
            .await
            .map_err(failed)?;
        decode("branchEvidence", json!(evidence))
    }

    pub async fn landing(&self, worktree: &WorktreeRef, device: Option<&str>) -> R<LandingFacts> {
        if !self.native_services() {
            return self
                .ask("landing", json!({"worktree":worktree,"device":device}))
                .await;
        }
        if let Some(device) = device {
            return self
                .peer(
                    device,
                    "host.git.landing",
                    json!({"worktree":worktree}),
                    GIT_TIMEOUT,
                )
                .await;
        }
        let facts = branches::worker_landing(&local_git().await?, worktree)
            .await
            .map_err(failed)?;
        decode("landing", json!(facts))
    }

    /// The Schedules service of `device` (None: this computer): `command(request)` of `SchedulesApi`, the one entry
    /// both this computer's service and a paired host's (`host.schedules.command`) answer.
    pub async fn schedules_command(
        &self,
        device: Option<&str>,
        request: &Value,
    ) -> R<SchedulesState> {
        if self.native_services()
            && let Some(device) = device
        {
            return self
                .peer(
                    device,
                    "host.schedules.command",
                    json!({"request":request}),
                    None,
                )
                .await;
        }
        if self.caps.services == Services::Desktop {
            let answer = crate::schedules::local_command(
                self.state().profile_dir()?,
                request.clone(),
                false,
                None,
            )
            .await
            .map_err(failed)?;
            return decode("schedules.command", answer);
        }
        self.ask(
            "schedules.command",
            json!({ "device": device, "request": request }),
        )
        .await
    }

    /// `create(draft)`: the new id comes from the save itself.
    pub async fn schedules_create(
        &self,
        device: Option<&str>,
        draft: &ScheduleDraft,
    ) -> R<ScheduleCreated> {
        if self.native_services()
            && let Some(device) = device
        {
            return self
                .peer(
                    device,
                    "host.schedules.create",
                    json!({"draft":draft}),
                    None,
                )
                .await;
        }
        if self.caps.services == Services::Desktop {
            let answer = crate::schedules::local_create(self.state().profile_dir()?, &json!(draft))
                .await
                .map_err(failed)?;
            return decode("schedules.create", answer);
        }
        self.ask(
            "schedules.create",
            json!({ "device": device, "draft": draft }),
        )
        .await
    }

    /// `appPorts.getPref(key)`: a stored preference's value on this computer; None when nothing is stored.
    pub async fn app_get_pref(&self, key: &str) -> R<Option<Value>> {
        if self.native_services() {
            return crate::prefs::get(self.state().profile_file()?, key)
                .map(|value| value.filter(|stored| !stored.is_null()))
                .map_err(failed);
        }
        self.ask("appPorts.getPref", json!({ "key": key })).await
    }
}
