//! Tool-disabled, ephemeral helper sessions for prompt suggestions and reasoning selection.
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use crate::accounts::{AccountRegistry, AccountStatus};
use crate::agent::adapter::{AgentAdapter, AgentSession};
use crate::agent::registry::AdapterRegistry;
use crate::agent::speed::SpeedMode;
use crate::agent::types::{
    AgentError, AgentEvent, ApprovalMode, BackendId, DirectApiConfig, SessionSpec,
    TurnFinishReason, TurnInput,
};

/// Why a request gave no suggestion, as `NextPromptUnavailable` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Failure {
    pub reason: &'static str,
    pub detail: Option<String>,
}

impl Failure {
    pub fn new(reason: &'static str, detail: impl Into<String>) -> Self {
        let detail = crate::redact::secret_like(&detail.into());
        Self {
            reason,
            detail: (!detail.trim().is_empty()).then(|| detail.trim().chars().take(200).collect()),
        }
    }

    fn of(error: &AgentError) -> Self {
        let reason = match error {
            AgentError::NotInstalled { .. }
            | AgentError::NoMatchingBackend { .. }
            | AgentError::InvalidSpec { .. } => "no_model",
            AgentError::Transport { .. } | AgentError::Timeout { .. } => "offline",
            AgentError::Provider {
                status: Some(401 | 403),
                ..
            } => "no_credentials",
            AgentError::Provider { .. } | AgentError::UnsupportedCapability { .. } => "refused",
            _ => "error",
        };
        Self::new(reason, error.to_string())
    }
}

/// The account and model a request runs on, and the adapter that runs it.
pub(super) struct Helper {
    pub adapter: Arc<dyn AgentAdapter>,
    pub spec: SessionSpec,
    /// `NextPromptModelUsed`.
    pub used: Value,
}

/// What the tab itself runs on: the fallback when no fast helper role is set.
pub(super) struct Own {
    pub backend: BackendId,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub sub_provider: Option<String>,
    pub isolated_env: std::collections::BTreeMap<String, String>,
    pub direct_api: Option<DirectApiConfig>,
}

/// One candidate to run a request on: an account's backend, model and serving options.
struct Chosen {
    backend: BackendId,
    account_id: Option<String>,
    model: Option<String>,
    sub_provider: Option<String>,
    isolated_env: std::collections::BTreeMap<String, String>,
    direct_api: Option<DirectApiConfig>,
    speed: SpeedMode,
    effort: Option<String>,
}

/// The fast helper role (`OrchestrationConfig.fastHelper`) as this computer can run it now.
enum FastHelper {
    /// No role is set: the tab's own account and model run the request.
    Unconfigured,
    Ready(Arc<dyn AgentAdapter>, Chosen),
    /// A role is set but cannot run now (its account removed, disabled, signed out, its CLI missing): the request is a
    /// quiet `unavailable`, never billed to the tab's own account instead.
    Unavailable(Failure),
}

fn fast_helper(registry: &AdapterRegistry, accounts: &AccountRegistry) -> FastHelper {
    let config = match accounts.orchestration_get() {
        Ok(config) => config.config,
        Err(error) => {
            return FastHelper::Unavailable(Failure::new(
                "error",
                format!("the fast helper role could not be read: {error}"),
            ));
        }
    };
    let Some(role) = config.fast_helper else {
        return FastHelper::Unconfigured;
    };
    let unavailable =
        |reason, detail: String| FastHelper::Unavailable(Failure::new(reason, detail));
    let Some(account) = accounts.get_account(&role.account_id) else {
        return unavailable(
            "no_model",
            "the fast helper's account was removed".to_owned(),
        );
    };
    if !account.enabled {
        return unavailable(
            "no_model",
            "the fast helper's account is turned off".to_owned(),
        );
    }
    match &account.status {
        AccountStatus::Ready => {}
        AccountStatus::NeedsAuth => {
            return unavailable(
                "no_credentials",
                "the fast helper's account needs signing in again".to_owned(),
            );
        }
        AccountStatus::BinaryMissing => {
            return unavailable(
                "no_model",
                format!(
                    "{} is not installed",
                    crate::agent::backend_display_name(account.backend)
                ),
            );
        }
        AccountStatus::Error { message } => return unavailable("error", message.clone()),
    }
    let resolved = match accounts.resolve_session(&role.account_id) {
        Ok(resolved) => resolved,
        Err(error) => return unavailable("no_model", error),
    };
    let Some(adapter) = registry.get(resolved.backend) else {
        return unavailable(
            "no_model",
            format!("Agent backend `{}` is not registered", resolved.backend),
        );
    };
    let direct_api = match resolved.backend {
        BackendId::DirectApi(provider) => {
            resolved
                .custom_base_url
                .clone()
                .map(|base_url| DirectApiConfig {
                    provider,
                    base_url: Some(base_url),
                    api_key_env: None,
                    max_output_tokens: None,
                    max_tool_rounds: None,
                })
        }
        _ => None,
    };
    FastHelper::Ready(
        adapter,
        Chosen {
            backend: resolved.backend,
            account_id: Some(resolved.account_id),
            model: Some(role.model_id),
            sub_provider: role.sub_provider,
            isolated_env: resolved.isolated_env,
            direct_api,
            speed: role.speed,
            effort: role.effort,
        },
    )
}

fn lightweight(
    models: &[crate::accounts::AccountModelDescriptor],
) -> Option<&crate::accounts::AccountModelDescriptor> {
    const TIERS: &[&str] = &["nano", "lite", "haiku", "flash", "mini"];
    models
        .iter()
        .filter_map(|model| {
            let id = model.id.to_ascii_lowercase();
            let rank = TIERS.iter().position(|tier| {
                id.split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|word| word == *tier)
            })?;
            Some(((rank, &model.id, &model.sub_provider), model))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, model)| model)
}

/// Suggestions report an unusable configured role. A thinking judge can fall back to its own account.
pub(super) fn helper(
    registry: &AdapterRegistry,
    accounts: &AccountRegistry,
    mut own: Own,
    judge: bool,
    cwd: PathBuf,
) -> Result<Helper, Failure> {
    let (adapter, chosen, role) = match fast_helper(registry, accounts) {
        FastHelper::Ready(adapter, chosen) => (adapter, chosen, "fastHelper"),
        FastHelper::Unavailable(failure) if !judge => return Err(failure),
        FastHelper::Unconfigured | FastHelper::Unavailable(_) => {
            if judge
                && let Some(account) = own
                    .account_id
                    .as_deref()
                    .and_then(|id| accounts.get_account(id))
                && let Some(model) = lightweight(&account.cached_models)
            {
                own.model = Some(model.id.clone());
                own.sub_provider.clone_from(&model.sub_provider);
            }
            let adapter = registry.get(own.backend).ok_or_else(|| {
                Failure::new(
                    "no_model",
                    format!("Agent backend `{}` is not registered", own.backend),
                )
            })?;
            let chosen = Chosen {
                backend: own.backend,
                account_id: own.account_id,
                model: own.model,
                sub_provider: own.sub_provider,
                isolated_env: own.isolated_env,
                direct_api: own.direct_api,
                speed: SpeedMode::Standard,
                effort: None,
            };
            (adapter, chosen, "session")
        }
    };
    let mut chosen = chosen;
    if judge || (chosen.backend != BackendId::Omp && chosen.effort.as_deref() == Some("auto")) {
        chosen.effort = if chosen.backend == BackendId::Omp {
            Some("off".into())
        } else {
            chosen
                .account_id
                .as_deref()
                .and_then(|id| accounts.get_account(id))
                .and_then(|a| {
                    a.cached_models.into_iter().find(|m| {
                        chosen.model.as_ref().is_some_and(|id| m.answers_to(id))
                            && (chosen.sub_provider.is_none()
                                || m.sub_provider == chosen.sub_provider)
                    })
                })
                .and_then(|m| {
                    m.reasoning_efforts
                        .into_iter()
                        .filter(|l| !l.is_empty() && l != "auto")
                        .min_by_key(|l| crate::accounts::models::ladder_rank(l))
                })
        };
    }
    // Stock omp names a model `<provider>/<id>` (the picker keeps the provider apart as `subProvider`), as main's
    // `resolveAccountSelection` spells it for an OMP tab.
    let model = if chosen.backend == BackendId::Omp {
        chosen
            .model
            .map(|model| omp_model_spec(chosen.sub_provider.as_deref(), model))
    } else {
        chosen.model
    };
    let mut spec = SessionSpec::new(session_id(), cwd);
    spec.backend = Some(chosen.backend);
    spec.account_id = chosen.account_id;
    spec.model = model.clone();
    spec.sub_provider = chosen.sub_provider;
    spec.isolated_env = chosen.isolated_env;
    spec.api_config = chosen.direct_api;
    spec.speed = chosen.speed;
    spec.effort = chosen.effort;
    spec.approval_mode = ApprovalMode::ReadOnly;
    spec.allow_session_grants = false;
    spec.ephemeral = true;
    spec.disable_tools = true;
    let model = model
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| crate::agent::backend_display_name(chosen.backend).to_owned());
    Ok(Helper {
        adapter,
        spec,
        used: json!({ "model": model, "role": role }),
    })
}

/// The `--model` stock omp takes for a picker's `(subProvider, modelId)`: `<subProvider>/<modelId>` (`openrouter` with
/// `anthropic/claude-sonnet-4-6` is `openrouter/anthropic/claude-sonnet-4-6`), the id alone when it already starts with
/// that provider (any case), has none or is stock's `@default`.
fn omp_model_spec(sub_provider: Option<&str>, model: String) -> String {
    let Some(sub) = sub_provider.map(str::trim).filter(|sub| !sub.is_empty()) else {
        return model;
    };
    let prefixed = model
        .get(..sub.len() + 1)
        .is_some_and(|head| head.eq_ignore_ascii_case(&format!("{sub}/")));
    if model.is_empty() || model == "@default" || prefixed {
        model
    } else {
        format!("{sub}/{model}")
    }
}

/// A one-off session's id, unique in this process: an adapter files a session's stdin and stop handle under it, so two
/// tabs whose requests start in the same millisecond never share one.
fn session_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "momo-suggest-{}-{}",
        now_ms(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// How long stopping the one-off session may take before it is left to end on its own.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Stops the one-off session, never waiting longer than [`STOP_TIMEOUT`].
async fn stop(adapter: &Arc<dyn AgentAdapter>, session: &mut AgentSession) {
    let _ = tokio::time::timeout(STOP_TIMEOUT, adapter.stop(session)).await;
}

/// Runs one request: starts the one-off session, sends `prompt`, gathers the reply until its turn ends, and stops the
/// session whatever happened. `cancel` turning true or `timeout` passing ends it early; a request cancelled before its
/// session started never starts one.
pub(super) async fn generate(
    helper: Helper,
    prompt: String,
    mut cancel: watch::Receiver<bool>,
    timeout: Duration,
) -> Result<String, Failure> {
    let Helper {
        adapter, mut spec, ..
    } = helper;
    let cancelled_failure = || Failure::new("error", "cancelled");
    if *cancel.borrow_and_update() {
        return Err(cancelled_failure());
    }
    // An empty folder of its own: no AGENTS.md or CLAUDE.md of the project rides along, nothing is there to touch.
    let folder = tempfile::Builder::new()
        .prefix("momo-suggest-")
        .tempdir()
        .map_err(|error| Failure::new("error", error.to_string()))?;
    spec.cwd = folder.path().to_path_buf();
    let mut turn = TurnInput::text(prompt);
    turn.speed = Some(spec.speed);
    turn.effort.clone_from(&spec.effort);
    let deadline = tokio::time::Instant::now() + timeout;
    let cancelled = async move {
        while !*cancel.borrow_and_update() {
            if cancel.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };
    tokio::pin!(cancelled);
    // The start runs on its own: a session that starts after the request was cancelled or timed out is stopped there
    // at once, never left running.
    let (started_tx, started_rx) = oneshot::channel();
    let starter = Arc::clone(&adapter);
    tokio::spawn(async move {
        if let Err(Ok(mut session)) = started_tx.send(starter.start(spec).await) {
            stop(&starter, &mut session).await;
        }
    });
    let timed_out = tokio::time::sleep_until(deadline);
    let mut session = wait_started(&adapter, started_rx, &mut cancelled, timed_out).await?;
    let Some(mut events) = session.take_events() else {
        stop(&adapter, &mut session).await;
        return Err(Failure::new("error", "the backend gave no event stream"));
    };
    let result = {
        let session = &session;
        let run = async {
            adapter
                .send_turn(session, turn)
                .await
                .map_err(|error| Failure::of(&error))?;
            let mut text = String::new();
            while let Some(event) = events.recv().await {
                match event {
                    AgentEvent::TextDelta { text: delta, .. } => text.push_str(&delta),
                    AgentEvent::TurnFinished { reason, .. } => {
                        return match reason {
                            TurnFinishReason::Completed
                            | TurnFinishReason::MaxTokens
                            | TurnFinishReason::Unknown => Ok(text),
                            _ => Err(Failure::new(
                                "refused",
                                format!("the turn ended: {reason:?}"),
                            )),
                        };
                    }
                    // The request runs no tool (`SessionSpec::disable_tools`): one that wants to act gets no
                    // suggestion, and its session stops before anything runs.
                    AgentEvent::ApprovalRequested { .. } | AgentEvent::ToolCallStarted { .. } => {
                        return Err(Failure::new("refused", "the model asked to use a tool"));
                    }
                    AgentEvent::Error { code, message, .. }
                        if !code.ends_with("_notice") && !code.ends_with("_warning") =>
                    {
                        return Err(Failure::new(
                            if code.contains("auth") {
                                "no_credentials"
                            } else {
                                "refused"
                            },
                            message,
                        ));
                    }
                    _ => {}
                }
            }
            Err(Failure::new("error", "the backend ended before its reply"))
        };
        tokio::select! {
            biased;
            () = &mut cancelled => Err(cancelled_failure()),
            () = tokio::time::sleep_until(deadline) => Err(Failure::new("offline", "timed out")),
            result = run => result,
        }
    };
    stop(&adapter, &mut session).await;
    drop(folder);
    result
}

/// Waits for the one-off session's start, cancel first (`biased`: a cancel already signalled wins over a start that is
/// ready at the same time). A cancel or timeout closes `started` before it gives up, so the session the start produced
/// is stopped exactly once, by whichever side holds it: here when it was already handed over (the send can complete just
/// before the cancel is seen), else by the starter, whose send fails once `started` is closed.
async fn wait_started(
    adapter: &Arc<dyn AgentAdapter>,
    mut started: oneshot::Receiver<Result<AgentSession, AgentError>>,
    cancelled: &mut (impl std::future::Future<Output = ()> + Unpin),
    timed_out: impl std::future::Future<Output = ()>,
) -> Result<AgentSession, Failure> {
    let failure = tokio::select! {
        biased;
        () = cancelled => Failure::new("error", "cancelled"),
        () = timed_out => Failure::new("offline", "timed out"),
        result = &mut started => return match result {
            Ok(result) => result.map_err(|error| Failure::of(&error)),
            Err(_) => Err(Failure::new("error", "the backend's start ended")),
        },
    };
    started.close();
    if let Ok(Ok(mut session)) = started.try_recv() {
        stop(adapter, &mut session).await;
    }
    Err(failure)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::super::suggest::TIMEOUT;
    use super::*;
    #[test]
    fn failures_name_a_reason_and_never_carry_a_secret() {
        let failure = Failure::new(
            "refused",
            "bad key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789",
        );
        assert_eq!(failure.reason, "refused");
        assert!(!failure.detail.unwrap().contains("abcdefghijklmnop"));
        assert_eq!(
            Failure::of(&AgentError::Transport {
                message: "down".into()
            })
            .reason,
            "offline"
        );
        assert_eq!(
            Failure::of(&AgentError::Provider {
                status: Some(401),
                message: "no".into(),
                retryable: false
            })
            .reason,
            "no_credentials"
        );
    }

    #[test]
    fn an_omp_model_names_its_provider_once() {
        // The picker's shape: `subProvider` apart from an id that has a `/` of its own.
        assert_eq!(
            omp_model_spec(Some("openrouter"), "anthropic/claude-sonnet-4-6".to_owned()),
            "openrouter/anthropic/claude-sonnet-4-6"
        );
        assert_eq!(
            omp_model_spec(
                Some("OpenRouter"),
                "openrouter/anthropic/claude-sonnet-4-6".to_owned()
            ),
            "openrouter/anthropic/claude-sonnet-4-6"
        );
        assert_eq!(
            omp_model_spec(None, "anthropic/claude-haiku-4-5".to_owned()),
            "anthropic/claude-haiku-4-5"
        );
        assert_eq!(
            omp_model_spec(Some(" "), "claude-haiku-4-5".to_owned()),
            "claude-haiku-4-5"
        );
        assert_eq!(
            omp_model_spec(Some("anthropic"), "@default".to_owned()),
            "@default"
        );
    }

    #[test]
    fn one_off_sessions_started_at_once_never_share_an_id() {
        let ids: std::collections::HashSet<String> = (0..64).map(|_| session_id()).collect();
        assert_eq!(ids.len(), 64);
    }

    /// An adapter that records the session ids it stopped.
    #[derive(Default)]
    struct Stops(std::sync::Mutex<Vec<String>>);

    impl AgentAdapter for Stops {
        fn id(&self) -> BackendId {
            BackendId::Omp
        }
        fn capabilities(&self) -> crate::agent::types::AgentCapabilities {
            crate::agent::types::AgentCapabilities::omp()
        }
        fn detect_installed(
            &self,
        ) -> crate::agent::adapter::BoxFuture<'_, crate::agent::types::InstalledBackend> {
            Box::pin(async {
                crate::agent::types::InstalledBackend::available(
                    BackendId::Omp,
                    crate::agent::types::DiscoverySource::UserInstall,
                )
            })
        }
        fn start(
            &self,
            spec: SessionSpec,
        ) -> crate::agent::adapter::BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                let (_tx, rx) = tokio::sync::mpsc::channel(1);
                Ok(AgentSession::new(
                    spec.session_id,
                    BackendId::Omp,
                    self.capabilities(),
                    rx,
                ))
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop<'a>(
            &'a self,
            session: &'a mut AgentSession,
        ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                self.0.lock().unwrap().push(session.id().to_owned());
                Ok(())
            })
        }
    }

    /// The barrier: the start's send into the channel has completed, and only then does the wait see the cancel (or
    /// the timeout). The session it was handed is stopped once, never dropped running.
    #[tokio::test]
    async fn a_session_handed_over_just_before_a_cancel_or_timeout_is_stopped_once() {
        let stops = Arc::new(Stops::default());
        let adapter: Arc<dyn AgentAdapter> = stops.clone();
        for (name, cancel) in [("cancelled", true), ("timed-out", false)] {
            let (started_tx, started_rx) = oneshot::channel();
            let session = adapter
                .start(SessionSpec::new(name, PathBuf::from(".")))
                .await
                .unwrap();
            assert!(started_tx.send(Ok(session)).is_ok(), "the send completed");
            let mut cancelled = std::pin::pin!(async move {
                if !cancel {
                    std::future::pending::<()>().await;
                }
            });
            let timed_out = async move {
                if cancel {
                    std::future::pending::<()>().await;
                }
            };
            let failure = wait_started(&adapter, started_rx, &mut cancelled, timed_out)
                .await
                .unwrap_err();
            assert_eq!(failure.reason, if cancel { "error" } else { "offline" });
        }
        assert_eq!(*stops.0.lock().unwrap(), ["cancelled", "timed-out"]);
    }

    /// The same race through [`generate`]: the cancel lands while the start is handing its session over.
    #[tokio::test]
    async fn a_cancel_during_the_start_stops_its_session_once() {
        /// Starts as [`Stops`] does, cancelling the request on its way out.
        struct CancelsOnStart(Arc<Stops>, watch::Sender<bool>);
        impl AgentAdapter for CancelsOnStart {
            fn id(&self) -> BackendId {
                self.0.id()
            }
            fn capabilities(&self) -> crate::agent::types::AgentCapabilities {
                self.0.capabilities()
            }
            fn detect_installed(
                &self,
            ) -> crate::agent::adapter::BoxFuture<'_, crate::agent::types::InstalledBackend>
            {
                self.0.detect_installed()
            }
            fn start(
                &self,
                spec: SessionSpec,
            ) -> crate::agent::adapter::BoxFuture<'_, Result<AgentSession, AgentError>>
            {
                Box::pin(async move {
                    let session = self.0.start(spec).await;
                    let _ = self.1.send(true);
                    session
                })
            }
            fn send_turn<'a>(
                &'a self,
                session: &'a AgentSession,
                input: TurnInput,
            ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
                self.0.send_turn(session, input)
            }
            fn interrupt<'a>(
                &'a self,
                session: &'a AgentSession,
            ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
                self.0.interrupt(session)
            }
            fn stop<'a>(
                &'a self,
                session: &'a mut AgentSession,
            ) -> crate::agent::adapter::BoxFuture<'a, Result<(), AgentError>> {
                self.0.stop(session)
            }
        }
        let stops = Arc::new(Stops::default());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let adapter: Arc<dyn AgentAdapter> = Arc::new(CancelsOnStart(stops.clone(), cancel_tx));
        let mut spec = SessionSpec::new(session_id(), PathBuf::from("."));
        spec.ephemeral = true;
        let helper = Helper {
            adapter,
            spec,
            used: json!({}),
        };
        let failure = generate(helper, "next?".into(), cancel_rx, TIMEOUT)
            .await
            .unwrap_err();
        assert_eq!(failure.reason, "error");
        // The starter's own stop (its send refused) or the wait's (handed over): one either way.
        tokio::time::timeout(Duration::from_secs(5), async {
            while stops.0.lock().unwrap().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the session is stopped");
        tokio::task::yield_now().await;
        assert_eq!(stops.0.lock().unwrap().len(), 1);
    }
}
