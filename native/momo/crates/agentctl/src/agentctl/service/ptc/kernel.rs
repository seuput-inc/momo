//! Volatile state owned by the control service. The per-tab Running permit
//! serializes cells. Release can revoke even an in-flight first assignment.
use super::{
    AgentControl, PtcContext,
    budget::{Checked, RETAIN},
    program::Variables,
};
use crate::agentctl::{journal::ptc::Visibility, service::host::SessionPin};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(900);
const POOL_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    vars: Variables,
    watch: Visibility,
}

#[derive(PartialEq)]
struct Owner {
    pin: SessionPin,
    lane: Option<String>,
    cwd: String,
    assignment: Option<(String, u64)>,
}

impl Owner {
    fn current(ctl: &AgentControl, ctx: &PtcContext) -> Checked<Self> {
        let state = ctl.host.state();
        let tab = state
            .tabs
            .iter()
            .find(|t| t.tab_id == ctx.caller.tab)
            .ok_or("caller_gone")?;
        Ok(Self {
            pin: tab.pin(),
            lane: tab.lane_tab.clone(),
            cwd: tab.cwd.clone(),
            assignment: ctx.caller.assignment.clone(),
        })
    }
}

pub(in crate::agentctl::service) struct Entry {
    owner: Arc<Owner>,
    // Count the entire idle representation, including source visibility.
    bytes: Arc<[u8]>,
    expires: Instant,
    timer: Option<tokio::task::AbortHandle>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
}

pub(super) struct Cell {
    owner: Arc<Owner>,
    pub vars: Variables,
}

impl Cell {
    pub fn open(
        ctl: &AgentControl,
        ctx: &PtcContext,
        reset: bool,
        watch: &mut Visibility,
    ) -> Checked<Self> {
        let owner = Owner::current(ctl, ctx)?;
        let mut mem = ctl.mem();
        let tab = &ctx.caller.tab;
        let now = Instant::now();
        if mem
            .ptc_sessions
            .get(tab)
            .is_some_and(|e| *e.owner != owner || e.expires <= now)
        {
            mem.ptc_sessions.remove(tab);
        }
        let entry = mem
            .ptc_sessions
            .entry(tab.clone())
            .or_insert_with(|| Entry {
                owner: Arc::new(owner),
                bytes: Arc::default(),
                expires: ctx.deadline,
                timer: None,
            });
        let owner = entry.owner.clone();
        let bytes = entry.bytes.clone();
        drop(mem);
        let vars = if reset || bytes.is_empty() {
            Variables::default()
        } else {
            ctx.budget.bytes(bytes.len())?;
            let snapshot: Snapshot = serde_json::from_slice(&bytes).map_err(|_| "invalid_state")?;
            *watch = snapshot.watch;
            snapshot.vars
        };
        Ok(Self { owner, vars })
    }

    pub fn commit(self, ctl: &AgentControl, ctx: &PtcContext, watch: Visibility) -> Checked<()> {
        let clear = self.vars.is_empty();
        let bytes: Arc<[u8]> = serde_json::to_vec(&Snapshot {
            vars: self.vars,
            watch,
        })
        .map_err(|_| "invalid_state")?
        .into();
        if bytes.len() > RETAIN {
            return Err("max_state");
        }
        ctx.budget.bytes(bytes.len())?;
        if Instant::now() >= ctx.deadline {
            return Err("timeout");
        }
        ctx.caller.check(ctl).map_err(|_| "caller_revoked")?;
        if *self.owner != Owner::current(ctl, ctx)? {
            return Err("caller_revoked");
        }
        let mut mem = ctl.mem();
        let tab = ctx.caller.tab.clone();
        let entry = mem.ptc_sessions.get(&tab).ok_or("caller_gone")?;
        if !Arc::ptr_eq(&entry.owner, &self.owner) || entry.expires <= Instant::now() {
            return Err("expired");
        }
        if clear {
            mem.ptc_sessions.remove(&tab);
            return Ok(());
        }
        let used: usize = mem.ptc_sessions.values().map(|e| e.bytes.len()).sum();
        if used - entry.bytes.len() + bytes.len() > POOL_BYTES {
            return Err("max_state");
        }
        let expires = Instant::now() + TTL;
        let weak = Arc::downgrade(&ctl.0);
        let owner = self.owner;
        let key = tab.clone();
        let timer =
            tokio::spawn(async move {
                tokio::time::sleep_until(expires).await;
                if let Some(inner) = weak.upgrade() {
                    let ctl = AgentControl(inner);
                    let mut mem = ctl.mem();
                    if mem.ptc_sessions.get(&key).is_some_and(|e| {
                        Arc::ptr_eq(&e.owner, &owner) && e.expires <= Instant::now()
                    }) {
                        mem.ptc_sessions.remove(&key);
                    }
                }
            });
        let entry = mem.ptc_sessions.get_mut(&tab).unwrap();
        entry.bytes = bytes;
        entry.expires = expires;
        if let Some(old) = entry.timer.replace(timer.abort_handle()) {
            old.abort();
        }
        Ok(())
    }
}

pub(super) fn completed(ctl: &AgentControl, tab: &str) {
    let mut mem = ctl.mem();
    if mem
        .ptc_sessions
        .get(tab)
        .is_some_and(|e| e.bytes.is_empty())
    {
        mem.ptc_sessions.remove(tab);
    }
    mem.ptc_running.remove(tab);
}
