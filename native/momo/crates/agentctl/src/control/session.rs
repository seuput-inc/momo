//! The local CLI's session identity, issued only by the host that started its adapter.
//! The socket token authenticates the local user. This additional proof identifies a particular adapter start.
use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

use super::router::Failure;
use crate::agent::{ApprovalMode, BackendId, SessionSpec, tool_output};
use crate::agentctl::service::native_lane;
use crate::agentctl::service::types::ControlTab;

pub type Epoch = tokio::sync::watch::Sender<u64>;

pub use crate::agent::lease::{ENV, RESTART_ENV, is_proof};
static LEASES: LazyLock<Mutex<HashMap<String, Arc<Lease>>>> = LazyLock::new(Default::default);

pub struct Lease {
    /// Distinguishes separate adapter starts even when their lane and generation numbers match.
    key: String,
    lane: String,
    backend: BackendId,
    epoch: Weak<Epoch>,
    generation: u64,
    restart_only: bool,
    outputs: Mutex<Option<OutputPolicy>>,
    attached: Arc<AtomicBool>,
}

pub(crate) enum OutputModeChange {
    Prepare,
    Commit,
    Rollback,
}

// Codex discovers tools while reopening its thread, before Momo has committed
// the new policy. Discovery may anticipate an upgrade. Access must wait for it.
struct OutputPolicy {
    mode: ApprovalMode,
    pending: Option<ApprovalMode>,
    archive: Option<Arc<tool_output::Archive>>,
}

/// Owns one adapter's credentials. A proposed replacement has its own lifetime
/// until the lane commits it, so a failed switch cannot revoke the running chat.
pub(crate) struct Binding {
    epoch: Arc<Epoch>,
    pub(crate) lease: Arc<Lease>,
}

impl Binding {
    pub(crate) fn issue(
        spec: &mut SessionSpec,
        generation: u64,
        replacing: bool,
    ) -> std::io::Result<Option<Self>> {
        let epoch = Arc::new(Epoch::new(generation));
        let Some(attached) = issue(spec, generation, &epoch)? else {
            return Ok(None);
        };
        // Discovery can run during startup, but the replacement must not act
        // on the old account's conversation before the switch is committed.
        attached.store(!replacing, Ordering::Release);
        let lease = Lease::lookup(&spec.env[ENV])
            .ok_or_else(|| std::io::Error::other("Missing session lease"))?;
        if tool_output::supported(spec) {
            *lease.outputs.relock() = Some(OutputPolicy {
                mode: spec.approval_mode,
                pending: None,
                archive: None,
            });
        }
        Ok(Some(Self { epoch, lease }))
    }

    pub(crate) fn attach(&self) {
        self.lease.attached.store(true, Ordering::Release);
    }

    pub(crate) fn matches(&self, lane: &str, backend: BackendId) -> bool {
        LEASES
            .relock()
            .get(&self.lease.key)
            .is_some_and(|lease| lease.valid() && lease.lane == lane && lease.backend == backend)
    }
}

impl Drop for Binding {
    fn drop(&mut self) {
        self.epoch.send_modify(|value| *value += 1);
        // Close this adapter's anonymous output files even if no new adapter starts.
        self.lease.outputs.relock().take();
        LEASES.relock().remove(&self.lease.key);
    }
}

impl Lease {
    pub(super) fn ptc_parent(&self, owner: &ControlTab, invocation: &str) -> String {
        let scope = serde_json::json!([
            "momo.ptc.mcp.v1",
            self.key,
            owner.tab_id,
            owner.session_path,
            invocation
        ]);
        crate::sha256_hex(scope.to_string().as_bytes())
    }

    pub(super) fn permits_local_tool(&self, tab: &ControlTab) -> bool {
        !self.restart_only
            && self.valid()
            && self.attached.load(Ordering::Acquire)
            && tab.lane_tab.as_deref() == Some(self.lane())
            && tab.backend.unwrap_or(BackendId::Omp) == self.backend
            && !tab.viewing
            && tab.device.is_none()
            && tab.status.is_up()
    }

    #[cfg(test)]
    pub(crate) async fn test_output(&self, args: serde_json::Value) -> Option<serde_json::Value> {
        let owner: ControlTab = serde_json::from_value(serde_json::json!({
            "tabId":"t", "sessionPath":"chat", "laneTab":self.lane(), "status":"running", "backend":self.backend
        })).unwrap();
        let frame =
            super::frame::Frame::parse(&serde_json::json!({"args":args}).to_string()).unwrap();
        let response = self.output_result(&owner, &frame).await.ok()?;
        serde_json::from_str(&response).ok()
    }

    pub(crate) fn has_outputs(&self) -> bool {
        self.outputs.relock().as_ref().is_some_and(|policy| {
            tool_output::permits(self.backend, policy.mode)
                || policy
                    .pending
                    .is_some_and(|mode| tool_output::permits(self.backend, mode))
        })
    }

    pub(crate) fn update_output_mode(&self, change: OutputModeChange, mode: ApprovalMode) {
        let mut outputs = self.outputs.relock();
        let Some(policy) = outputs.as_mut() else {
            return;
        };
        match change {
            OutputModeChange::Prepare => policy.pending = Some(mode),
            OutputModeChange::Commit => {
                policy.mode = mode;
                // An earlier acknowledgement must not clear the next pending change.
                if policy.pending == Some(mode) {
                    policy.pending = None;
                }
            }
            OutputModeChange::Rollback => {
                policy.pending = None;
                policy.mode = mode;
            }
        }
        if !tool_output::permits(self.backend, mode) {
            policy.archive = None;
        }
    }

    pub(super) async fn output_result(
        &self,
        tab: &ControlTab,
        frame: &super::frame::Frame,
    ) -> Result<String, Failure> {
        let denied = || Failure {
            code: "unauthorized",
            message: "No active output archive.".into(),
        };
        let archive = {
            let mut outputs = self.outputs.relock();
            let policy = outputs.as_mut().ok_or_else(denied)?;
            if !self.permits_local_tool(tab)
                || !tool_output::permits(self.backend, policy.mode)
                || policy.pending.is_some()
            {
                return Err(denied());
            }
            policy.archive.get_or_insert_with(Default::default).clone()
        };
        let args = frame
            .raw("args")
            .and_then(|v| serde_json::from_str(v).ok())
            .unwrap_or_default();
        let result = archive.call(&args).await;
        // A downgrade can revoke this archive while file I/O is in flight.
        if !self.permits_local_tool(tab)
            || !self.outputs.relock().as_ref().is_some_and(|policy| {
                policy.pending.is_none()
                    && policy
                        .archive
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &archive))
            })
        {
            return Err(denied());
        }
        // Empty text on a bypass means the caller keeps its original result.
        let missing = result.is_none() && args.get("id").is_some();
        let text = if missing {
            "Output unavailable."
        } else {
            result.as_deref().unwrap_or_default()
        };
        Ok(serde_json::json!({"text":text,"isError":missing}).to_string())
    }

    pub(super) fn valid(&self) -> bool {
        self.epoch
            .upgrade()
            .is_some_and(|epoch| *epoch.borrow() == self.generation)
    }

    pub fn lane(&self) -> &str {
        &self.lane
    }
    pub fn lifetime(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        let receiver = self.epoch.upgrade()?.subscribe();
        let valid = *receiver.borrow() == self.generation;
        valid.then_some(receiver)
    }

    pub(super) fn may_discover(&self) -> bool {
        !self.restart_only
            && self.valid()
            && !crate::agentctl::service::revoked_native_session(&self.lane, None)
    }

    /// The emergency credential cannot discover or invoke other tools, or even select a target.
    pub(super) fn allows(&self, frame: &super::frame::Frame) -> bool {
        !self.restart_only
            || (frame.text("method").as_deref() == Some("tool")
                && frame.text("tool").as_deref() == Some("momo_bot")
                && frame
                    .raw("args")
                    .and_then(|args| serde_json::from_str::<serde_json::Value>(args).ok())
                    == Some(serde_json::json!({"action":"restart_self"})))
    }

    pub fn lookup(proof: &str) -> Option<Arc<Self>> {
        if proof.len() != 64 {
            return None;
        }
        LEASES
            .relock()
            .get(&crate::sha256_hex(proof.as_bytes()))
            .filter(|lease| lease.valid())
            .cloned()
    }

    pub(super) async fn owner(&self) -> Result<ControlTab, Failure> {
        let revoked = || Failure {
            code: "unauthorized",
            message: "This session lease was revoked or its conversation ended.".into(),
        };
        if !self.valid() || !self.attached.load(Ordering::Acquire) {
            return Err(revoked());
        }
        // A replacement adapter can call MCP before the new lane's first
        // observation is published. Refresh the desktop even on a cache miss.
        // The refreshed snapshot must still prove a unique, live local owner.
        let control = native_lane(&self.lane, self.backend, None)
            .map(|(control, _)| control)
            .or_else(|| {
                crate::agentctl::service::instance(crate::agentctl::service::desktop::PORT).ok()
            })
            .ok_or_else(revoked)?;
        // A snapshot failure says nothing about revocation. Never authorize from the
        // cached row or echo the snapshot. The next call can refresh this same lease.
        control.host.fresh().await.map_err(|_| Failure {
            code: "unavailable",
            message: "Could not refresh the desktop session state. Retry the tool call.".into(),
        })?;
        let (control, tab) = native_lane(&self.lane, self.backend, None).ok_or_else(revoked)?;
        if !self.valid() || control.worker_revoked(&tab) {
            return Err(revoked());
        }
        Ok(tab)
    }
}

pub fn issue(
    spec: &mut SessionSpec,
    generation: u64,
    epoch: &Arc<Epoch>,
) -> std::io::Result<Option<Arc<AtomicBool>>> {
    spec.env.retain(|key, _| !is_proof(key));
    if !spec.hosted || !spec.env.contains_key("MOMO_CLI_COMMAND") {
        return Ok(None);
    }
    let Some(backend) = spec.backend.filter(|b| b.uses_session_cli()) else {
        return Ok(None);
    };
    issue_for_lane(
        &spec.session_id,
        backend,
        generation,
        epoch,
        spec.bot_coordinator && !spec.ephemeral && !spec.disable_tools,
        &mut spec.env,
    )
    .map(Some)
}

pub fn issue_for_lane(
    lane: &str,
    backend: BackendId,
    generation: u64,
    epoch: &Arc<Epoch>,
    bot: bool,
    env: &mut BTreeMap<String, String>,
) -> std::io::Result<Arc<AtomicBool>> {
    // Both proofs die with the adapter start. A broken MCP connection or missing tool
    // credential must not prevent the bot's own shell from asking for a restart.
    let mut bytes = [0; 64];
    crate::sys::random(&mut bytes)?;
    let mut leases = LEASES.relock();
    leases.retain(|_, lease| lease.valid());
    let attached = Arc::new(AtomicBool::new(true));
    for (key, secret) in [(ENV, &bytes[..32]), (RESTART_ENV, &bytes[32..])] {
        if key == RESTART_ENV && !bot {
            continue;
        }
        let proof = crate::hex(secret);
        let lease = Lease {
            key: crate::sha256_hex(proof.as_bytes()),
            lane: lane.to_owned(),
            backend,
            epoch: Arc::downgrade(epoch),
            generation,
            restart_only: key == RESTART_ENV,
            outputs: Default::default(),
            attached: Arc::clone(&attached),
        };
        leases.insert(lease.key.clone(), Arc::new(lease));
        env.insert(key.into(), proof);
    }
    Ok(attached)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn tool_output_discovery_during_rebind_never_grants_early_access() {
        let mut spec = SessionSpec::new("local", ".");
        spec.hosted = true;
        spec.backend = Some(BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex));
        spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
        spec.approval_mode = ApprovalMode::Ask;
        let binding = Binding::issue(&mut spec, 1, false).unwrap().unwrap();
        let lease = &binding.lease;
        let save = serde_json::json!({"command":"cargo test","result":{"output":"line\n".repeat(900),"exit_code":0}});
        lease.update_output_mode(OutputModeChange::Prepare, ApprovalMode::AutoApprove);
        assert!(lease.has_outputs());
        assert!(lease.test_output(save.clone()).await.is_none());
        lease.update_output_mode(OutputModeChange::Rollback, ApprovalMode::Ask);
        assert!(!lease.has_outputs());
        lease.update_output_mode(OutputModeChange::Prepare, ApprovalMode::AutoApprove);
        lease.update_output_mode(OutputModeChange::Commit, ApprovalMode::AutoApprove);
        assert!(lease.test_output(save.clone()).await.is_some());
        lease.update_output_mode(OutputModeChange::Prepare, ApprovalMode::ReadOnly);
        assert!(lease.test_output(save.clone()).await.is_none());
        lease.update_output_mode(OutputModeChange::Commit, ApprovalMode::ReadOnly);
        assert!(!lease.has_outputs());
        assert!(lease.test_output(save).await.is_none());
    }

    #[tokio::test]
    async fn tool_output_archive_is_dropped_with_its_own_adapter() {
        let mut spec = SessionSpec::new("local", ".");
        spec.hosted = true;
        spec.backend = Some(BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex));
        spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
        for mode in [
            crate::agent::ApprovalMode::Ask,
            crate::agent::ApprovalMode::AutoApprove,
        ] {
            spec.approval_mode = mode;
            let binding = Binding::issue(&mut spec, 1, false).unwrap().unwrap();
            let lease = Lease::lookup(&spec.env[ENV]).unwrap();
            assert_eq!(
                lease.has_outputs(),
                mode == crate::agent::ApprovalMode::AutoApprove
            );
            let mut owner: ControlTab = serde_json::from_value(serde_json::json!({
                "tabId":"t", "sessionPath":"chat", "laneTab":"local", "status":"running","backend":spec.backend
            })).unwrap();
            let frame = super::super::frame::Frame::parse(
                &serde_json::json!({"args":{"command":"git diff",
                    "result":{"output":"+ changed line\n".repeat(800),"exit_code":0}
                }})
                .to_string(),
            )
            .unwrap();
            if mode == crate::agent::ApprovalMode::AutoApprove {
                let first = lease.output_result(&owner, &frame).await.unwrap();
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&first).unwrap()["text"],
                    ""
                );
                let response = lease.output_result(&owner, &frame).await.unwrap();
                assert!(response.contains("800 lines") && response.contains("momo_output"));
            } else {
                assert!(lease.output_result(&owner, &frame).await.is_err());
            }
            owner.lane_tab = Some("another".into());
            assert!(lease.output_result(&owner, &frame).await.is_err());
            let weak = Arc::downgrade(&lease);
            drop(lease);
            drop(binding);
            assert!(weak.upgrade().is_none());
            assert!(Lease::lookup(&spec.env[ENV]).is_none());
        }
    }

    #[test]
    fn bot_restart_self_survives_a_lost_tool_proof_but_not_a_replaced_start() {
        let mut spec = SessionSpec::new("self-restart", ".");
        spec.hosted = true;
        spec.backend = Some(BackendId::ProviderCli(
            crate::agent::ProviderCliKind::Antigravity,
        ));
        spec.env.insert("MOMO_CLI_COMMAND".into(), "momo".into());
        spec.env
            .insert(RESTART_ENV.to_lowercase(), "inherited".into());
        let epoch = Arc::new(Epoch::new(1));
        issue(&mut spec, 1, &epoch).unwrap();
        assert!(
            !spec
                .env
                .keys()
                .any(|key| key.eq_ignore_ascii_case(RESTART_ENV))
        );
        spec.bot_coordinator = true;
        issue(&mut spec, 1, &epoch).unwrap();
        let ordinary = &spec.env[ENV];
        let recovery = &spec.env[RESTART_ENV];
        LEASES
            .relock()
            .remove(&crate::sha256_hex(ordinary.as_bytes()));
        assert!(Lease::lookup(ordinary).is_none());
        let held = Lease::lookup(recovery).unwrap();
        assert_eq!(held.lane(), "self-restart");
        assert!(!held.may_discover());
        let allows = |request| held.allows(&super::super::frame::Frame::parse(request).unwrap());
        assert!(allows(
            r#"{"method":"tool","tool":"momo_bot","args":{"action":"restart_self"}}"#
        ));
        for frame in [
            r#"{"method":"hostTools"}"#,
            r#"{"method":"tool","tool":"momo_sessions","args":{}}"#,
            r#"{"method":"tool","tool":"momo_ptc","args":{}}"#,
            r#"{"method":"tool","tool":"momo_bot","args":{"action":"list"}}"#,
            r#"{"method":"tool","tool":"momo_bot","args":{"action":"restart_self","bot":"other"}}"#,
        ] {
            assert!(!allows(frame));
        }
        epoch.send_replace(2);
        assert!(Lease::lookup(recovery).is_none());
        assert!(!held.valid());
    }

    #[test]
    fn a_wire_spec_cannot_claim_a_lane_and_stopped_starts_lose_their_proof() {
        let mut spec: SessionSpec = serde_json::from_value(serde_json::json!({
            "sessionId":"lane","cwd":"/","hosted":true, "backend":{"kind":"provider_cli","provider":"codex"},
            "env":{"MOMO_CLI_COMMAND":"momo"}
        })).unwrap();
        let epoch = Arc::new(Epoch::new(1));
        issue(&mut spec, 1, &epoch).unwrap();
        assert!(!spec.env.contains_key(ENV));
        spec.hosted = true;
        issue(&mut spec, 1, &epoch).unwrap();
        let proof = spec.env.get(ENV).unwrap();
        let held = Lease::lookup(proof).unwrap();
        epoch.send_replace(2);
        assert!(!held.valid());
        assert!(Lease::lookup(proof).is_none());
    }
}
