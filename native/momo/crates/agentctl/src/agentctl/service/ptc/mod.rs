//! Native plan execution. Front ends submit a plan. Only the service can mint
//! its context. Momo tools go through AgentControl::run and MCP reads through
//! the plan's admitted server connections.
mod budget;
mod evaluate;
mod execute;
mod find;
mod kernel;
mod mcp;
mod plan;
mod policy;
mod program;
mod result;
#[cfg(test)]
mod tests;
pub(super) mod validate;

use super::{
    AgentControl, CallId, ControlTab, ToolOutcome,
    fail::{R, fail},
};
use crate::{agentctl::journal::ptc::Sources, relock::Relock};
pub(super) use budget::OUTPUT as RESPONSE_BYTES;
use budget::{Checked, ExecutionBudget};
pub(super) use execute::run;
pub(super) use find::{find, skills};
pub(super) use kernel::Entry;
pub(super) use policy::VerifiedCaller;
use result::ControlData;
pub(super) use result::{OpStatus, home_response};
use serde_json::Value;
use std::sync::Arc;
use tokio::time::Instant;

struct PtcContext {
    caller: VerifiedCaller,
    parent: CallId,
    budget: Arc<ExecutionBudget>,
    deadline: Instant,
    home_scope: Option<String>,
    mcp: mcp::Connections,
    sources: Arc<std::sync::Mutex<Sources>>,
}

// A scoped return channel lets the existing ordinary tool and journal wire
// keep exactly ToolOutcome. Each future owns its own channel even in a join.
#[derive(Default)]
struct State {
    output: Option<(ControlData, OpStatus)>,
    problem: Option<&'static str>,
    failure: Option<&'static str>,
    produced: usize,
    writing: bool,
    joined: Vec<String>,
}
tokio::task_local! {
    static CHILD: Arc<ChildScope>;
    static QUEUED: VerifiedCaller;
}
struct ChildScope {
    home_skills: bool,
    sources: Arc<std::sync::Mutex<Sources>>,
    caller: VerifiedCaller,
    budget: Arc<ExecutionBudget>,
    state: std::sync::Mutex<State>,
}
pub(super) fn active() -> bool {
    CHILD.try_with(|_| ()).is_ok()
}

// Direct calls retain normal discovery. Inside a plan the permission belongs
// only to the explicit home skill step, including both lookups made by match.
pub(super) fn allows_home_skills() -> bool {
    CHILD.try_with(|child| child.home_skills).unwrap_or(true)
}

// Capture the address from the very listing that supplied the excerpt.
// Looking up its id later could bind an old excerpt to a replacement file.
pub(super) fn remember_recalled(hits: &[Value], rows: &[super::types::StoredSession]) -> R<()> {
    CHILD
        .try_with(|child| {
            let mut recalled = std::collections::BTreeSet::new();
            for id in hits.iter().filter_map(|h| h["session"].as_str()) {
                let mut matches = rows.iter().filter(|row| row.id == id);
                let Some(row) = matches.next() else {
                    return fail("hidden");
                };
                if row.hidden || row.path.is_empty() || matches.next().is_some() {
                    return fail("hidden");
                }
                recalled.insert((id.to_owned(), row.device.clone(), row.path.clone()));
            }
            child.sources.relock().recalled.append(&mut recalled);
            Ok(())
        })
        .unwrap_or(Ok(()))
}

pub(super) fn queued_caller() -> Option<VerifiedCaller> {
    CHILD.try_with(|c| c.caller.for_queue()).ok()
}
pub(super) async fn resume_queued<T>(
    caller: &VerifiedCaller,
    job: impl Future<Output = R<T>>,
) -> R<T> {
    QUEUED.scope(caller.clone(), job).await
}
pub(super) fn check_write(ctl: &AgentControl) -> R<()> {
    CHILD
        .try_with(|c| c.caller.check(ctl))
        .or_else(|_| QUEUED.try_with(|c| c.check(ctl)))
        .unwrap_or(Ok(()))
}
pub(super) fn check_target(ctl: &AgentControl, caller: &ControlTab, target: &ControlTab) -> R<()> {
    if active() {
        let state = ctl.host.state();
        let Some(t) = state.tabs.iter().find(|t| {
            t.tab_id == target.tab_id
                && t.session_path == target.session_path
                && t.device == target.device
        }) else {
            return fail("target_changed");
        };
        ctl.refuse_hidden(t, caller)?;
    }
    Ok(())
}
pub(super) fn writing(ctl: &AgentControl) -> R<()> {
    check_write(ctl)?;
    let _ = CHILD.try_with(|c| c.state.relock().writing = true);
    Ok(())
}
pub(super) fn remember_joined(id: &str) -> bool {
    CHILD
        .try_with(|c| c.state.relock().joined.push(id.into()))
        .is_ok()
}
impl ChildScope {
    fn charge(&self, s: &mut State, n: usize) -> Checked<()> {
        s.produced += n;
        if s.produced > budget::RETAIN {
            return Err("max_step_data");
        }
        self.budget.ops(1)?;
        self.budget.bytes(n)
    }
}
pub(super) fn bounded(value: &Value) -> R<()> {
    CHILD
        .try_with(|c| {
            let mut s = c.state.relock();
            if let Err(code) = c.charge(&mut s, budget::size(value)) {
                s.problem = Some(code);
                return fail(code);
            }
            Ok(())
        })
        .unwrap_or(Ok(()))
}
pub(super) fn failure_code(code: &'static str) {
    let _ = CHILD.try_with(|c| c.state.relock().failure = Some(code));
}
pub(super) fn emit(data: Value, status: OpStatus) {
    let _ = CHILD.try_with(|c| {
        let mut s = c.state.relock();
        let extra = budget::size(&data).saturating_sub(s.produced);
        if let Err(code) = c.charge(&mut s, extra) {
            s.problem = Some(code)
        }
        s.output = Some((ControlData(data), status));
    });
}
