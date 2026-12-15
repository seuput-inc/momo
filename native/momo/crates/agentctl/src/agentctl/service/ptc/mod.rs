//! Native plan execution. Front ends submit a plan. Only the service can mint
//! its context, and every operation goes back through AgentControl::run.
mod budget;
mod evaluate;
mod execute;
mod plan;
mod policy;
mod result;
#[cfg(test)]
mod tests;
pub(super) mod validate;

use super::{
    AgentControl, CallId, ControlTab, ToolOutcome,
    fail::{R, fail},
};
use crate::relock::Relock;
use budget::{Checked, ExecutionBudget};
pub(super) use execute::run;
pub(super) use policy::VerifiedCaller;
use result::ControlData;
pub(super) use result::OpStatus;
use serde_json::Value;
use std::sync::Arc;
use tokio::time::Instant;

struct PtcContext {
    caller: VerifiedCaller,
    parent: CallId,
    budget: Arc<ExecutionBudget>,
    deadline: Instant,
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
    caller: VerifiedCaller,
    budget: Arc<ExecutionBudget>,
    state: std::sync::Mutex<State>,
}
pub(super) fn active() -> bool {
    CHILD.try_with(|_| ()).is_ok()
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
