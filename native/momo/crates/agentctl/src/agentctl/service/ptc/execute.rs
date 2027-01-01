use super::super::util::join;
use super::{budget::*, plan::*, result::*, *};
use crate::{
    agentctl::journal::{
        ptc::{Identity, Visibility, hash},
        session_fates::FateState,
    },
    relock::Relock,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, timeout_at};

// Keep the per-tab permit until even an already-admitted timed-out effect
// has returned to the service. No other plan may race its cleanup.
struct Running(AgentControl, String);
impl Drop for Running {
    fn drop(&mut self) {
        kernel::completed(&self.0, &self.1);
    }
}

// The boxed boundary breaks the recursive future type. Only a PtcTool can
// enter run() here, so no plan can recursively execute another plan.
pub(in crate::agentctl::service) fn run<'a>(
    ctl: &'a AgentControl,
    tab: &'a str,
    args: Value,
    call: Option<CallId>,
) -> join::BoxFut<'a, ToolOutcome> {
    join::boxed(async move {
        let start = Instant::now();
        let Some(parent) = call.filter(|c| !c.id.is_empty()) else {
            return rejected("missing_parent");
        };
        let plan = match validate::parse(&args) {
            Ok(p) => p,
            Err(code) => return rejected(code),
        };
        if plan.kernel.is_some() && parent.resent {
            return rejected("unknown");
        }
        let deadline = start + Duration::from_millis(plan.timeout_ms.unwrap_or(DEFAULT_MS));
        let Ok(caller) = VerifiedCaller::verify(ctl, tab, deadline) else {
            return rejected("invalid_caller");
        };
        if parent
            .local_session
            .as_ref()
            .is_some_and(|s| s != &caller.session)
        {
            return rejected("session_changed");
        }
        if !ctl.mem().ptc_running.insert(tab.into()) {
            return rejected("busy");
        }
        let running = Arc::new(Running(ctl.clone(), tab.into()));
        let home_scope = if plan.uses_home() {
            match timeout_at(deadline, home_access(ctl, &caller)).await {
                Ok(Ok(scope)) => Some(scope),
                Ok(Err(code)) => return rejected(code),
                Err(_) => return rejected("timeout"),
            }
        } else {
            None
        };
        let id = Identity::new(
            caller.device.as_deref(),
            &caller.session,
            &parent.id,
            plan.request_id.as_deref(),
            args,
        );
        // Home plans are pure reads. Even a named request must resolve
        // references and permissions anew and never persist private text.
        let record = home_scope.is_none() && (plan.request_id.is_some() || plan.writes());
        let began = ctl
            .plans
            .relock()
            .begin(&id, ctl.now(), parent.resent, record);
        let mut context = PtcContext {
            caller,
            parent,
            budget: Default::default(),
            deadline,
            home_scope,
            mcp: Default::default(),
            sources: Default::default(),
        };
        let sensitive = plan
            .steps
            .iter()
            .any(|step| matches!(step.tool, PtcTool::Mcp | PtcTool::Find | PtcTool::Recall));
        let needs_mcp = plan.steps.iter().any(Step::uses_mcp);
        match began {
            Err(code) => return rejected(code),
            Ok(Some(_)) if context.home_scope.is_some() => return rejected("hidden"),
            Ok(Some(mut saved)) => {
                if sensitive
                    && saved
                        .sessions
                        .sources
                        .as_ref()
                        .is_none_or(|s| needs_mcp && !s.mcp_complete)
                {
                    return redact(saved.result, "hidden");
                }
                if let Err(code) = visible(ctl, &context, &mut saved.sessions).await {
                    return redact(saved.result, code);
                }
                return saved.result;
            }
            Ok(None) => {}
        }
        let mut sessions = Visibility {
            sources: sensitive.then(|| Sources {
                mcp_complete: needs_mcp,
                ..Sources::default()
            }),
            ..Default::default()
        };
        // Check every declared MCP operation before executing even an earlier
        // write. The admitted routes live only for this plan.
        let mut outcome =
            match timeout_at(deadline, context.mcp.preflight(ctl, &context.caller, &plan)).await {
                Err(_) => rejected("timeout"),
                Ok(Err(code)) => rejected(code),
                Ok(Ok(())) => execute(&running, &context, &plan, &id, &mut sessions).await,
            };
        context.mcp.close().await;
        if record {
            let saved = ctl.plans.relock().finish(&id, &outcome, sessions);
            if saved.is_err() {
                outcome = redact(outcome, "journal_unavailable")
            }
        }
        outcome
    })
}

fn redact(mut outcome: ToolOutcome, code: &str) -> ToolOutcome {
    // This is our own versioned JSON receipt, never the text of a child tool.
    let Ok(mut receipt) = serde_json::from_str::<Value>(&outcome.text) else {
        return rejected(code);
    };
    if let Some(fields) = receipt.as_object_mut() {
        fields.remove("_sources");
    }
    receipt["selected"] = json!({});
    receipt["retryable"] = json!([]);
    if let Some(ops) = receipt["ops"].as_array_mut() {
        for row in ops {
            if let Some(fields) = row.as_object_mut() {
                fields.remove("sha");
            }
        }
    }
    receipt["status"] = json!(if receipt["completedWrites"]
        .as_array()
        .is_some_and(|ids| !ids.is_empty())
    {
        "partial"
    } else {
        "failed"
    });
    receipt["code"] = json!(code);
    outcome.text = receipt.to_string();
    outcome.is_error = true;
    outcome
}

fn includes(ids: &HashSet<String>, t: &ControlTab) -> bool {
    ids.contains(&t.tab_id)
        || t.former_ids.iter().any(|id| ids.contains(id))
        || t.session_path.as_deref().is_some_and(|p| {
            ids.contains(p) || super::super::text::saved_id(p).is_some_and(|id| ids.contains(id))
        })
}

async fn home_access(ctl: &AgentControl, caller: &VerifiedCaller) -> Checked<String> {
    caller.check(ctl).map_err(|_| "caller_revoked")?;
    let state = ctl.host.state();
    let tab = state
        .tabs
        .iter()
        .find(|t| t.tab_id == caller.tab)
        .ok_or("caller_gone")?;
    ctl.home_authorized(tab)
        .await
        .map_err(|_| "home_unavailable")
}

async fn visible(ctl: &AgentControl, ctx: &PtcContext, watch: &mut Visibility) -> Checked<()> {
    let check = async {
        if Instant::now() >= ctx.deadline {
            return Err("timeout");
        }
        let state = ctl.host.fresh().await.map_err(|_| "state_unavailable")?;
        ctx.caller.check(ctl).map_err(|_| "caller_revoked")?;
        if let Some(sources) = &watch.sources
            && !sources.mcp.is_empty()
        {
            let tab = state
                .tabs
                .iter()
                .find(|t| t.tab_id == ctx.caller.tab)
                .ok_or("caller_gone")?;
            mcp::check_sources(ctl, tab, &sources.mcp).await?;
        }
        {
            let mem = ctl.mem();
            for id in &watch.ids {
                if let Some(row) = mem.stored.get(id) {
                    watch.stored.insert((row.device.clone(), row.path.clone()));
                }
            }
        }
        // As in host_shows and stored_shows, require a current visible row
        // from its owner. Fetch one listing per device, even for a large group.
        for t in state
            .tabs
            .iter()
            .filter(|t| t.device.is_some() && includes(&watch.ids, t))
        {
            let path = t
                .session_path
                .clone()
                .filter(|p| !p.is_empty())
                .ok_or("hidden")?;
            watch.stored.insert((t.device.clone(), path));
        }
        for device in watch.stored.iter().map(|(d, _)| d).collect::<HashSet<_>>() {
            let mut rows = ctl
                .host
                .stored(device.as_deref(), None)
                .await
                .map_err(|_| "hidden")?;
            // A stop can explain a missing list row, but never gives a
            // receipt permission to return an excerpt after deletion.
            if let Some(sources) = &watch.sources
                && !sources.recalled.is_empty()
            {
                if device.is_none()
                    && sources.recalled.iter().any(|(_, owner, path)| {
                        owner.is_none() && !rows.iter().any(|r| &r.path == path)
                    })
                {
                    let tab = state
                        .tabs
                        .iter()
                        .find(|t| t.tab_id == ctx.caller.tab)
                        .ok_or("caller_gone")?;
                    for row in ctl.recall_bot_rows(tab).await.map_err(|_| "hidden")? {
                        if !rows.iter().any(|r| r.path == row.path) {
                            rows.push(row);
                        }
                    }
                }
                let current = ctl.host.state();
                let fates = ctl.fates();
                for (id, owner, path) in &sources.recalled {
                    if owner != device {
                        continue;
                    }
                    let mut matches = rows.iter().filter(|r| &r.id == id);
                    let row = matches.next().ok_or("hidden")?;
                    if matches.next().is_some()
                        || row.hidden
                        || &row.path != path
                        || current.deleted_at_id(id).is_some()
                        || current.deleted_at_path(path, owner.as_deref()).is_some()
                        || fates
                            .of(path, owner.as_deref())
                            .is_some_and(|f| f.session.hidden || f.state == FateState::Deleted)
                    {
                        return Err("hidden");
                    }
                }
            }
            let mut listed = HashSet::new();
            for row in rows {
                if row.hidden && watch.stored.contains(&(device.clone(), row.path.clone())) {
                    return Err("hidden");
                }
                listed.insert(row.path);
            }
            let state = ctl.host.state();
            for address @ (d, path) in &watch.stored {
                if d != device || listed.contains(path) {
                    continue;
                }
                // A successful stop can remove the very row an earlier list
                // returned. Absence alone is never evidence of deletion.
                let deleted = watch.deleted.contains(address)
                    || state.deleted_at_path(path, d.as_deref()).is_some();
                if !deleted
                    || ctl
                        .fates()
                        .of(path, d.as_deref())
                        .is_some_and(|f| f.session.hidden)
                {
                    return Err("hidden");
                }
            }
        }
        // Before each wave (including every $from resolution) and before
        // projecting the final result, require the original private binding.
        if let Some(scope) = &ctx.home_scope
            && &home_access(ctl, &ctx.caller).await? != scope
        {
            return Err("home_changed");
        }
        // No await between the final local visibility check and projection.
        let state = ctl.host.state();
        let caller = state
            .tabs
            .iter()
            .find(|t| t.tab_id == ctx.caller.tab)
            .ok_or("caller_gone")?;
        for t in state.tabs.iter().filter(|t| includes(&watch.ids, t)) {
            ctl.refuse_hidden(t, caller).map_err(|_| "hidden")?;
        }
        ctx.caller.check(ctl).map_err(|_| "caller_revoked")
    };
    timeout_at(ctx.deadline, check)
        .await
        .map_err(|_| "timeout")?
}

fn collect_sessions(ctl: &AgentControl, step: &Step, op: &Op, watch: &mut Visibility) {
    let Some(ControlData(value)) = &op.data else {
        return;
    };
    if step.tool == PtcTool::SessionStop
        && op.status == OpStatus::Succeeded
        && value["deleted"] == true
        && let Some(id) = value["session"].as_str()
        && let Some(fate) = ctl.fate_of(&ctl.host.state(), id)
        && fate.state == FateState::Deleted
        && !fate.session.hidden
        && let Some(path) = fate.session.path
    {
        watch.deleted.insert((fate.session.device, path));
    }
    let ids = &mut watch.ids;
    if step.tool == PtcTool::Item {
        for id in value["items"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([value])
            .filter_map(|item| item["worker"].as_str())
        {
            ids.insert(id.into());
        }
    } else {
        for id in value["ids"]
            .as_array()
            .into_iter()
            .flatten()
            .chain([&value["session"], &value["winner"]])
            .filter_map(Value::as_str)
        {
            ids.insert(id.into());
        }
    }
}

// A dependent read starts a new wave even when it has the same group.
pub(super) fn wave(steps: &[Step], completed: usize) -> usize {
    let first = &steps[0];
    if first.group.is_none() || first.effect() != Effect::Read {
        return 1;
    }
    let mut n = 1;
    for step in steps.iter().take(READS).skip(1) {
        if step.group != first.group || step.effect() != Effect::Read || step.after > completed {
            break;
        }
        n += 1;
    }
    n
}
async fn execute(
    running: &Arc<Running>,
    ctx: &PtcContext,
    plan: &Plan,
    identity: &Identity,
    watch: &mut Visibility,
) -> ToolOutcome {
    let ctl = &running.0;
    let cell = if let Some(program) = &plan.kernel {
        match kernel::Cell::open(ctl, ctx, program.reset, watch) {
            Ok(cell) => Some((program, cell)),
            Err(code) => return rejected(code),
        }
    } else {
        None
    };
    let mut ops: Vec<Op> = Vec::new();
    let mut error = None;
    while ops.len() < plan.steps.len() {
        let rest = &plan.steps[ops.len()..];
        if let Err(code) = visible(ctl, ctx, watch).await {
            error = Some(code);
            ops.extend(rest.iter().map(|s| Op::stopped(s, code)));
            break;
        }
        let batch = &rest[..wave(rest, ops.len())];
        let results = join::all(
            batch
                .iter()
                .map(|step| join::boxed(one(running, ctx, identity, step, &ops)))
                .collect(),
        )
        .await;
        for (step, op) in batch.iter().zip(results) {
            collect_sessions(ctl, step, &op, watch);
            ops.push(op)
        }
        if let Some(sources) = &mut watch.sources {
            let mut pending = ctx.sources.relock();
            for (id, device, path) in &pending.recalled {
                watch.ids.insert(id.clone());
                watch.stored.insert((device.clone(), path.clone()));
            }
            sources.mcp.append(&mut pending.mcp);
            sources.recalled.append(&mut pending.recalled);
        }
        // A crash in a later call must not erase earlier confirmed writes.
        // A checkpoint is a terminal unknown receipt on restart, never a cursor
        // from which unfinished operations may run again.
        if batch[0].effect() == Effect::Write && ops.len() < plan.steps.len() {
            let checkpoint = finish(plan, &ops, &ctx.budget, Some("unknown"));
            if ctl
                .plans
                .relock()
                .finish(identity, &checkpoint, watch.clone())
                .is_err()
            {
                error = Some("journal_unavailable");
                ops.extend(
                    plan.steps[ops.len()..]
                        .iter()
                        .map(|s| Op::stopped(s, "writes_stopped")),
                );
                break;
            }
        }
    }
    if error.is_none() {
        error = visible(ctl, ctx, watch).await.err()
    }
    if let Some((program, mut cell)) = cell
        && error.is_none()
        && !ops.iter().any(Op::failed)
    {
        if let Err(code) = program.run(&mut cell.vars, &ops, &ctx.budget, ctx.deadline) {
            return finish(plan, &ops, &ctx.budget, Some(code));
        }
        let result = finish_cell(plan, &ops, &ctx.budget, None, Some(&cell.vars));
        if !result.is_error
            && let Err(code) = cell.commit(ctl, ctx, std::mem::take(watch))
        {
            return finish(plan, &ops, &ctx.budget, Some(code));
        }
        return result;
    }
    finish(plan, &ops, &ctx.budget, error)
}

fn child_id(parent: &CallId, step: &str, iteration: u64) -> CallId {
    CallId {
        id: hash(&json!(["momo.ptc.child.v1", parent.id, step, iteration])),
        resent: false,
        local_session: parent.local_session.clone(),
    }
}

async fn one(
    running: &Arc<Running>,
    ctx: &PtcContext,
    identity: &Identity,
    step: &Step,
    prior: &[Op],
) -> Op {
    let ctl = &running.0;
    let write = step.effect() == Effect::Write;
    // A queued open is accepted by the host, even though it has no session id yet.
    if write && prior.iter().any(Op::failed) {
        return Op::stopped(step, "writes_stopped");
    }
    let args = match evaluate::arguments(step, prior, &ctx.budget) {
        Ok(args) => args,
        Err(code) => return Op::stopped(step, code),
    };
    if let Err(code) = ctx.budget.call(write) {
        return Op::stopped(step, code);
    }
    if ctx.caller.check(ctl).is_err() {
        return Op::stopped(step, "caller_revoked");
    }
    let child = Arc::new(ChildScope {
        home_skills: ctx.home_scope.is_some() && step.tool == PtcTool::Skill && step.uses_home(),
        sources: ctx.sources.clone(),
        caller: ctx.caller.clone(),
        budget: ctx.budget.clone(),
        state: Mutex::default(),
    });
    let call = child_id(&ctx.parent, &step.id, 0);
    let id = call.id.clone();
    let tab = &ctx.caller.tab;
    let owner = running.clone();
    let name = step.tool.name();
    if let Err(code) = ctl.plans.relock().step(identity, &id, name, &args, write) {
        return Op::stopped(step, code);
    }
    if step.tool == PtcTool::Mcp {
        return match timeout_at(ctx.deadline, ctx.mcp.call(ctl, &ctx.caller, &args)).await {
            Ok(Ok((output, fingerprint))) => {
                ctx.sources.relock().mcp.insert(fingerprint);
                let data = json!({"output":output});
                if let Err(code) = child.charge(&mut child.state.relock(), size(&data)) {
                    return Op::stopped(step, code);
                }
                Op {
                    id: step.id.clone(),
                    status: OpStatus::Succeeded,
                    data: Some(ControlData(data)),
                    code: None,
                    write: false,
                }
            }
            Ok(Err(code)) => Op::stopped(step, code),
            Err(_) => Op::stopped(step, "timeout"),
        };
    }
    let tool = step.tool;
    let mut future = Box::pin(CHILD.scope(child.clone(), async move {
        let public = owner.0.run(&owner.1, name, args, Some(call)).await;
        // Only these tools return a defined JSON document or a single text
        // field. Never scrape prose from the session or work tools.
        if !public.is_error {
            let data = match tool {
                PtcTool::Find
                | PtcTool::Skill
                | PtcTool::Recall
                | PtcTool::HomeSearch
                | PtcTool::HomeRead
                | PtcTool::HomeLinks => serde_json::from_str::<Value>(&public.text)
                    .ok()
                    .filter(Value::is_object),
                PtcTool::Memory => Some(json!({"text":public.text})),
                _ => None,
            };
            if let Some(data) = data {
                emit(data, OpStatus::Succeeded);
            }
        }
        public
    }));
    let public = match timeout_at(ctx.deadline, &mut future).await {
        Ok(out) => Some(out),
        Err(_) if child.state.relock().writing => {
            // Only drain a future already polled under CHILD. Its task-local
            // scope travels with it, so subsequent writes still see expiry.
            // A merge may already be confirmed while its worker retires.
            let status = child
                .state
                .relock()
                .output
                .as_ref()
                .map(|(_, status)| *status);
            let owner = running.clone();
            tokio::spawn(async move {
                let _ = future.await;
                let joined = std::mem::take(&mut child.state.relock().joined);
                owner.0.release_views(&owner.1, joined).await;
                if let Some(mut calls) = owner.0.calls() {
                    let _ = calls.acknowledge(&id);
                }
            });
            let mut op = Op::stopped(step, "timeout");
            op.write = true;
            op.status = status.unwrap_or(OpStatus::Unknown);
            return op;
        }
        Err(_) => None,
    };
    let state = std::mem::take(&mut *child.state.relock());
    ctl.release_views(tab, state.joined).await;
    let Some(public) = public else {
        return Op::stopped(step, "timeout");
    };
    if write && let Some(mut calls) = ctl.calls() {
        let _ = calls.acknowledge(&id);
    }
    let (data, status) = match state.output {
        Some((data, status)) => (Some(data), status),
        None if public.is_error => (None, OpStatus::Failed),
        // A replay or unconfirmed host result supplies no structured proof.
        None => (None, OpStatus::Unknown),
    };
    let mut op = Op::from_child(
        step,
        ExecutionOutcome {
            public,
            data,
            status,
        },
    );
    if op.status == OpStatus::Failed
        && let Some(code) = state.failure
    {
        op.code = Some(code);
    }
    if let Some(code) = state.problem {
        op.code = Some(code);
        op.data = None
    }
    op
}
