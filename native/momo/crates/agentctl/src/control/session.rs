//! The local CLI's session identity, issued only by the host that started its adapter.
//! The socket token authenticates the local user. This additional proof identifies a particular adapter start.
use crate::relock::Relock;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, Weak};

use crate::agent::{BackendId, SessionSpec};
use crate::agentctl::service::types::ControlTab;
use crate::agentctl::service::{AgentControl, native_lane};

pub type Epoch = tokio::sync::watch::Sender<u64>;

pub use crate::agent::lease::ENV;
static LEASES: LazyLock<Mutex<HashMap<String, Arc<Lease>>>> = LazyLock::new(Default::default);

pub struct Lease {
    lane: String,
    backend: BackendId,
    epoch: Weak<Epoch>,
    generation: u64,
}

impl Lease {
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
        self.valid() && !crate::agentctl::service::revoked_native_session(&self.lane, None)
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

    pub(super) async fn owner(&self) -> Option<(AgentControl, ControlTab)> {
        if !self.valid() {
            return None;
        }
        // A replacement adapter can call MCP before the new lane's first
        // observation is published. Refresh the desktop even on a cache miss.
        // The refreshed snapshot must still prove a unique, live local owner.
        let control = native_lane(&self.lane, self.backend, None)
            .map(|(control, _)| control)
            .or_else(|| {
                crate::agentctl::service::instance(crate::agentctl::service::desktop::PORT).ok()
            })?;
        control.host.fresh().await.ok()?;
        let (control, tab) = native_lane(&self.lane, self.backend, None)?;
        (self.valid() && !control.worker_revoked(&tab)).then_some((control, tab))
    }
}

pub fn issue(spec: &mut SessionSpec, generation: u64, epoch: &Arc<Epoch>) -> std::io::Result<()> {
    spec.env.retain(|key, _| !key.eq_ignore_ascii_case(ENV));
    if !spec.hosted || !spec.env.contains_key("MOMO_CLI_COMMAND") {
        return Ok(());
    }
    let Some(backend) = spec.backend.filter(|b| b.uses_session_cli()) else {
        return Ok(());
    };
    let proof = issue_for_lane(&spec.session_id, backend, generation, epoch)?;
    spec.env.insert(ENV.to_owned(), proof);
    Ok(())
}

pub fn issue_for_lane(
    lane: &str,
    backend: BackendId,
    generation: u64,
    epoch: &Arc<Epoch>,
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
    let mut leases = LEASES.relock();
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
