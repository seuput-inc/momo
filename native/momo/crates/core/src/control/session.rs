//! The local CLI's session identity, issued only by the host that started its adapter.
//! The socket token authenticates the local user. This additional proof identifies a particular adapter start.
use std::collections::HashMap;
use std::sync::{
    Arc, LazyLock, Mutex, Weak,
    atomic::{AtomicU64, Ordering},
};

use crate::agent::{BackendId, SessionSpec};
use crate::agentctl::service::types::ControlTab;
use crate::agentctl::service::{AgentControl, native_lane};

pub(crate) const ENV: &str = "MOMO_SESSION_LEASE";
static LEASES: LazyLock<Mutex<HashMap<String, Arc<Lease>>>> = LazyLock::new(Default::default);

pub(crate) struct Lease {
    lane: String,
    backend: BackendId,
    epoch: Weak<AtomicU64>,
    generation: u64,
}

impl Lease {
    pub(super) fn valid(&self) -> bool {
        self.epoch
            .upgrade()
            .is_some_and(|epoch| epoch.load(Ordering::SeqCst) == self.generation)
    }

    pub(super) fn may_discover(&self) -> bool {
        self.valid() && !crate::agentctl::service::revoked_native_session(&self.lane, None)
    }

    pub(super) fn lookup(proof: &str) -> Option<Arc<Self>> {
        if proof.len() != 64 {
            return None;
        }
        LEASES
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&crate::sha256_hex(proof.as_bytes()))
            .filter(|lease| lease.valid())
            .cloned()
    }

    pub(super) async fn owner(&self) -> Option<(AgentControl, ControlTab)> {
        if !self.valid() {
            return None;
        }
        let (control, _) = native_lane(&self.lane, self.backend, None)?;
        control.host.fresh().await.ok()?;
        let (control, tab) = native_lane(&self.lane, self.backend, None)?;
        (self.valid() && !control.worker_revoked(&tab)).then_some((control, tab))
    }
}

pub(crate) fn mcp_cli(spec: &SessionSpec) -> Option<&str> {
    (spec.hosted && !spec.disable_tools && !spec.ephemeral && spec.env.contains_key(ENV))
        .then(|| spec.env.get("MOMO_CLI_COMMAND").map(String::as_str))
        .flatten()
}

pub(crate) fn issue(
    spec: &mut SessionSpec,
    generation: u64,
    epoch: &Arc<AtomicU64>,
) -> std::io::Result<()> {
    if !spec.hosted || !spec.env.contains_key("MOMO_CLI_COMMAND") {
        return Ok(());
    }
    let Some(backend) = spec.backend else {
        return Ok(());
    };
    let proof = issue_for_lane(&spec.session_id, backend, generation, epoch)?;
    spec.env.insert(ENV.to_owned(), proof);
    Ok(())
}

pub(crate) fn issue_for_lane(
    lane: &str,
    backend: BackendId,
    generation: u64,
    epoch: &Arc<AtomicU64>,
) -> std::io::Result<String> {
    let mut bytes = [0; 32];
    crate::sys::random(&mut bytes)?;
    let proof = crate::hex(&bytes);
    let lease = Lease {
        lane: lane.to_owned(),
        backend,
        epoch: Arc::downgrade(epoch),
        generation,
    };
    let mut leases = LEASES.lock().unwrap_or_else(|p| p.into_inner());
    leases.retain(|_, lease| lease.valid());
    leases.insert(crate::sha256_hex(proof.as_bytes()), Arc::new(lease));
    Ok(proof)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wire_spec_cannot_claim_a_lane_and_stopped_starts_lose_their_proof() {
        let mut spec: SessionSpec = serde_json::from_value(serde_json::json!({
            "sessionId":"lane","cwd":"/","hosted":true, "backend":{"kind":"provider_cli","provider":"codex"},
            "env":{"MOMO_CLI_COMMAND":"momo"}
        })).unwrap();
        let epoch = Arc::new(AtomicU64::new(1));
        issue(&mut spec, 1, &epoch).unwrap();
        assert!(!spec.env.contains_key(ENV));
        spec.hosted = true;
        issue(&mut spec, 1, &epoch).unwrap();
        let proof = spec.env.get(ENV).unwrap();
        let held = Lease::lookup(proof).unwrap();
        epoch.fetch_add(1, Ordering::SeqCst);
        assert!(!held.valid());
        assert!(Lease::lookup(proof).is_none());
    }
}
