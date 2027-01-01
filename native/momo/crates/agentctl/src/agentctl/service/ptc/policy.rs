use super::super::{
    AgentControl, ControlTab, Tool,
    fail::{R, fail},
};
use crate::control::desktop::{PtcLease, ptc_lease};
use serde_json::Value;
use tokio::time::Instant;

/// Captured from the host, never deserialized. The generation is the one at
/// admission, even when a fresh worker later inherits the same tab.
#[derive(Clone, Debug)]
pub(in crate::agentctl::service) struct VerifiedCaller {
    pub(super) tab: String,
    pub(super) session: String,
    pub(super) device: Option<String>,
    lane: Option<String>,
    pub(super) assignment: Option<(String, u64)>,
    lease: Option<PtcLease>,
    deadline: Option<Instant>,
}
fn assignment(ctl: &AgentControl, tab: &ControlTab) -> Option<(String, u64)> {
    ctl.items()
        .bound_worker(Some(&tab.tab_id), tab.session_path.as_deref())
        .map(|(id, g)| (id.into(), g))
}
impl VerifiedCaller {
    pub(super) fn verify(ctl: &AgentControl, id: &str, deadline: Instant) -> R<Self> {
        let state = ctl.host.state();
        let Some(t) = state.tabs.iter().find(|t| t.tab_id == id) else {
            return fail("invalid_caller");
        };
        let Some(session) = t.session_path.as_ref().filter(|s| !s.is_empty()) else {
            return fail("missing_session");
        };
        let caller = Self {
            tab: id.into(),
            session: session.clone(),
            device: t.device.clone(),
            lane: t.lane_tab.clone(),
            assignment: assignment(ctl, t),
            lease: ptc_lease(),
            deadline: Some(deadline),
        };
        caller.check(ctl)?;
        Ok(caller)
    }
    /// Admission is the synchronous effect. The host queue owns the accepted
    /// open from here on, under exactly the same caller and lease.
    pub(super) fn for_queue(&self) -> Self {
        Self {
            deadline: None,
            ..self.clone()
        }
    }

    pub(in crate::agentctl::service) fn check(&self, ctl: &AgentControl) -> R<()> {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return fail("timeout");
        }
        let state = ctl.host.state();
        let Some(t) = state.tabs.iter().find(|t| t.tab_id == self.tab) else {
            return fail("caller_gone");
        };
        if !state.enabled
            || self.tab.starts_with("outside:")
            || !t.status.is_up()
            || t.viewing
            || t.session_moved
            || t.session_path.as_deref() != Some(&self.session)
            || t.device != self.device
            || t.lane_tab != self.lane
            || self.lease.as_ref().is_some_and(|l| !l.permits(t))
            || ctl.scope_refusal(t, Tool::Ptc, &Value::Null).is_some()
            || ctl
                .items()
                .revoked_worker(t.device.as_deref(), &self.tab, Some(&self.session))
            || assignment(ctl, t) != self.assignment
            || self
                .assignment
                .as_ref()
                .is_some_and(|(key, g)| !ctl.holds_item(t, key, *g))
        {
            return fail("caller_revoked");
        }
        Ok(())
    }
}
