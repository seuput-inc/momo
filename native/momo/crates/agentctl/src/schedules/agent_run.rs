//! A fresh CLI or Direct API scheduled turn. Account credentials stay inside the registered adapter.
use crate::relock::Relock;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde_json::json;
use tokio::sync::oneshot;

use crate::accounts::AccountModelDescriptor;
use crate::agent::{
    AgentAdapter, AgentEvent, ApprovalDecision, ApprovalMode, BackendId, SessionSpec, SpeedMode,
    TokenUsage, TurnInput,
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
    RUNS.relock().remove(run).is_some()
}

fn refused(message: impl ToString) -> Fault {
    Fault::new("schedule_not_dispatched", message.to_string())
}

fn configure_turn(
    spec: &mut SessionSpec,
    models: &[AccountModelDescriptor],
    auto_approve: bool,
    mut input: TurnInput,
) -> TurnInput {
    spec.approval_mode = if auto_approve {
        ApprovalMode::FullAccess
    } else {
        ApprovalMode::Ask
    };
    spec.allow_session_grants = false;
    let id = spec.model.as_deref().unwrap_or_default();
    let variant = crate::accounts::models::effort_variant_of(models, id);
    let model = models
        .iter()
        .find(|m| {
            m.answers_to(id)
                && (spec.sub_provider.is_none()
                    || m.sub_provider.is_none()
                    || spec.sub_provider == m.sub_provider)
        })
        .or_else(|| variant.map(|(family, _)| family));
    if let Some((family, level)) = variant {
        spec.model = Some(family.id.clone());
        if spec.effort.as_deref().is_none_or(|e| e == "auto") {
            spec.effort = Some(level.to_owned());
        }
    }
    // Auto is a Momo selection. Only concrete levels advertised for this account's model go on the wire.
    let levels = model
        .map(|m| m.reasoning_efforts.as_slice())
        .unwrap_or_default();
    if spec.effort.as_deref() == Some("auto") {
        spec.effort = crate::agent::effort::classify(
            &input.prompt,
            false,
            crate::agent::effort::Role::Chat,
            levels,
        );
        if matches!(spec.backend, Some(BackendId::DirectApi(_)))
            && crate::accounts::models::supports_auto(levels)
        {
            input.auto_levels = levels.to_vec();
        }
    } else {
        spec.effort = spec.effort.take().filter(|level| levels.contains(level));
    }
    input.effort.clone_from(&spec.effort);
    input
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
    let registered = crate::accounts::get_registered_account(&p.account_id)
        .filter(|a| a.enabled && a.backend == p.backend)
        .ok_or_else(|| refused("The selected schedule account is unavailable."))?;
    let input = configure_turn(
        &mut spec,
        &registered.cached_models,
        p.auto_approve,
        TurnInput::text(prompt),
    );
    let mut log = OpenOptions::new()
        .append(true)
        .create(true)
        .open(p.log)
        .ok();
    if let Some(log) = &mut log {
        let _ = writeln!(log, "$ momo schedule {}\n# {}\n", p.backend, p.cwd);
    }
    let (cancel, cancelled) = oneshot::channel();
    RUNS.relock().insert(p.run.clone(), cancel);
    let events = call.events.clone();
    tokio::spawn(async move {
        let mut facts = RunFacts::default();
        let result = turn(
            adapter.as_ref(),
            spec,
            input,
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
    input: TurnInput,
    log: &mut Option<File>,
    facts: &mut RunFacts,
    mut cancelled: oneshot::Receiver<()>,
) -> Result<i32, String> {
    crate::agent::backends::detect::with_host_tool_env(&mut spec.env).await;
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
                AgentEvent::ApprovalRequested { request_id, .. } if adapter.answers_approvals() => {
                    adapter
                        .respond_approval(
                            &session,
                            &request_id,
                            ApprovalDecision::Deny {
                                reason: Some("scheduled run cannot ask".into()),
                            },
                        )
                        .await
                        .map_err(|error| error.to_string())?;
                }
                AgentEvent::Error {
                    code,
                    message,
                    retryable,
                } if retryable || code.ends_with("_warning") || code.ends_with("_notice") => {
                    // The run log doubles as its delivered answer, so keep diagnostics in the core log.
                    eprintln!(
                        "momo-core: {}: {}",
                        session.id(),
                        crate::redact::secret_like(&message)
                    );
                }
                AgentEvent::Error { message, .. } => return Err(message),
                _ => {}
            }
        }
    }
    .await;
    if let Err(error) = adapter.stop(&mut session).await {
        eprintln!(
            "momo-core: couldn't stop {}: {}",
            session.id(),
            crate::redact::secret_like(&error.to_string())
        );
    }
    result
}

#[cfg(test)]
mod tests;
