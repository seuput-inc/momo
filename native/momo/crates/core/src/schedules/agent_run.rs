//! A fresh CLI or Direct API scheduled turn. Account credentials stay inside the registered adapter.
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

use crate::agent::{
    AgentAdapter, AgentEvent, ApprovalMode, BackendId, SessionSpec, SpeedMode, TokenUsage,
    TurnInput,
};
use crate::server::{Call, Fault, Reply};

static RUNS: LazyLock<Mutex<HashMap<String, oneshot::Sender<()>>>> =
    LazyLock::new(Default::default);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    run: String,
    account_id: String,
    backend: BackendId,
    model: Option<String>,
    sub_provider: Option<String>,
    effort: Option<String>,
    #[serde(default)]
    speed: SpeedMode,
    auto_approve: bool,
    cwd: String,
    prompt: String,
    log: String,
}

pub(super) fn stop(run: &str) -> bool {
    super::locked(&RUNS).remove(run).is_some()
}

fn refused(message: impl ToString) -> Fault {
    Fault::new("schedule_not_dispatched", message.to_string())
}

pub(super) async fn launch(call: &Call) -> Result<Reply, Fault> {
    let p: Params = call.params()?;
    let account = crate::accounts::resolve_session_isolation(&p.account_id).map_err(refused)?;
    if account.backend != p.backend || account.backend == BackendId::Omp {
        return Err(refused(
            "The selected schedule account does not match its backend.",
        ));
    }
    let service = crate::agent::ipc::shared_service();
    let adapter = service
        .registry()
        .get(p.backend)
        .ok_or_else(|| refused("No adapter is registered for the selected schedule account."))?;
    let prompt = tokio::fs::read_to_string(&p.prompt)
        .await
        .map_err(refused)?;
    let mut spec = SessionSpec::new(format!("schedule-{}", p.run), &p.cwd);
    spec.account_id = Some(account.account_id);
    spec.backend = Some(account.backend);
    spec.isolated_env = account.isolated_env;
    spec.model = p.model;
    spec.sub_provider = p.sub_provider;
    spec.speed = p.speed;
    spec.effort = p.effort;
    spec.approval_mode = if p.auto_approve {
        ApprovalMode::AutoApprove
    } else {
        ApprovalMode::Ask
    };
    spec.allow_session_grants = false;
    let mut log = OpenOptions::new()
        .append(true)
        .create(true)
        .open(p.log)
        .ok();
    if let Some(log) = &mut log {
        let _ = writeln!(log, "$ momo schedule {}\n# {}\n", p.backend, p.cwd);
    }
    let (cancel, cancelled) = oneshot::channel();
    super::locked(&RUNS).insert(p.run.clone(), cancel);
    let events = call.events.clone();
    tokio::spawn(async move {
        let mut facts = RunFacts::default();
        let result = turn(
            adapter.as_ref(),
            spec,
            prompt,
            &mut log,
            &mut facts,
            cancelled,
        )
        .await;
        let error = result
            .as_ref()
            .err()
            .map(|message| crate::redact::secret_like(message));
        if let (Some(log), Some(error)) = (&mut log, &error) {
            let _ = writeln!(log, "\n{error}");
        }
        drop(log);
        stop(&p.run);
        let mut ended = json!({"run": p.run, "code": result.ok()});
        if let Some(error) = error {
            ended["error"] = error.into();
        }
        if let Some(id) = facts.journal_id
            && let Some(store) = service.registry().journal_store()
            && store.exists(&id).unwrap_or(false)
        {
            ended["session"] = crate::sessions::journal_ref(p.backend, &id).into();
        }
        let usage = facts.usage;
        if !usage.is_empty() {
            ended["usage"] = json!({"input":usage.input_tokens, "output":usage.output_tokens,
                "cacheRead":usage.cache_read_tokens, "cacheWrite":usage.cache_write_tokens, "cost":usage.cost_usd.unwrap_or_default()});
        }
        events.send("schedules.launchEnded", &ended);
    });
    Reply::json(&())
}

#[derive(Default)]
struct RunFacts {
    journal_id: Option<String>,
    usage: TokenUsage,
}

async fn turn(
    adapter: &dyn AgentAdapter,
    mut spec: SessionSpec,
    prompt: String,
    log: &mut Option<File>,
    facts: &mut RunFacts,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<i32, String> {
    let mut input = TurnInput::text(prompt);
    input.effort.clone_from(&spec.effort);
    crate::agent::backends::detect::with_login_shell_path(&mut spec.env).await;
    let mut session = tokio::select! {
        biased;
        _ = &mut cancelled => return Ok(130),
        started = adapter.start(spec) => started.map_err(|error| error.to_string())?,
    };
    facts.journal_id = session
        .resume_handle()
        .and_then(|handle| handle.journal_id());
    let result = async {
        let mut events = session
            .take_events()
            .ok_or("The scheduled turn has no event stream.")?;
        let send = adapter.send_turn(&session, input);
        tokio::pin!(send);
        let mut sent = false;
        loop {
            let event = tokio::select! {
                biased;
                _ = &mut cancelled => return Ok(130),
                result = &mut send, if !sent => {
                    result.map_err(|error| error.to_string())?;
                    sent = true;
                    continue;
                }
                event = events.recv() => event
            };
            match event.ok_or("The scheduled turn ended without a result.")? {
                AgentEvent::TextDelta { text, .. } => {
                    if let Some(log) = log {
                        let _ = log.write_all(text.as_bytes());
                    }
                }
                AgentEvent::Usage { usage } if matches!(adapter.id(), BackendId::DirectApi(_)) => {
                    crate::agent::accumulate_usage(&mut facts.usage, &usage);
                }
                AgentEvent::Usage { usage } => facts.usage = usage,
                AgentEvent::TurnStarted {
                    resume_handle: Some(handle),
                    ..
                } => facts.journal_id = handle.journal_id(),
                AgentEvent::TurnFinished {
                    reason,
                    resume_handle,
                    ..
                } => {
                    if let Some(handle) = resume_handle {
                        facts.journal_id = handle.journal_id();
                    }
                    return if reason.delivered() {
                        Ok(0)
                    } else {
                        Err(format!("The scheduled turn ended: {reason:?}"))
                    };
                }
                AgentEvent::ApprovalRequested { .. } if adapter.answers_approvals() => {
                    return Err("The scheduled turn needs interactive approval.".into());
                }
                AgentEvent::Error { message, .. } => return Err(message),
                _ => {}
            }
        }
    }
    .await;
    adapter
        .stop(&mut session)
        .await
        .map_err(|error| error.to_string())?;
    result
}
