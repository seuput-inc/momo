//! Prompt suggestions on a tab of another backend (Claude Code, Codex CLI, Antigravity, a direct API, on this computer
//! or a paired host's). omp's bridge makes them for an OMP tab (`resources/gui-bridge/modes/next-prompt-engine.ts`); a
//! tab on another backend runs no omp and no bridge, so its lane makes them here and speaks the bridge's commands and
//! frames (`next-prompt-contracts.ts`): `get_next_prompt`, `next_prompt_set`, `next_prompt_shown`,
//! `set_next_prompt_draft`, `refresh_next_prompt`, `cancel_next_prompt`, `set_next_prompt_children` and
//! `complete_inline` in, `next_prompt_config` and `next_prompt_update` out. The composer shows them as it shows an OMP
//! tab's: the best one as the placeholder (Tab/→ accepts), the rest as chips.
//!
//! One request per finished turn, made as a one-off session of the model the fast helper role names
//! (`OrchestrationConfig.fastHelper`), else of the tab's own account and model: in an empty folder of its own (no
//! project context file rides along), read-only, kept in no backend's history (`SessionSpec::ephemeral`), cut at
//! [`TIMEOUT`] and stopped the moment it is no longer wanted (a keystroke, a new turn, the tab closing, the switch off).
//! A failure is a quiet `unavailable` frame, never an error of the tab's own session.
//!
//! The rules are the bridge's in small (its `next-prompt-core.ts` runs in omp's process, which this lane does not
//! have): the same limits, the reply language of the user's own messages, never an excerpt of what the user typed,
//! a line in the assistant's voice or one restating the user's last message dropped.

#[path = "suggest_voice.rs"]
mod voice;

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
    AgentError, AgentEvent, ApprovalMode, BackendId, DirectApiConfig, HistoryMessage, SessionSpec,
    TurnFinishReason, TurnInput,
};

/// How long one request may take, the backend's start included (a CLI starts in seconds).
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// At most this many candidates: the best (placeholder) plus the chips (`MAX_CANDIDATES`).
pub const MAX_CANDIDATES: usize = 3;
/// One candidate's limit in Korean, Chinese or Japanese (`MAX_CANDIDATE_CHARS_CJK`) and in other scripts
/// (`MAX_CANDIDATE_CHARS`); the request asks for [`ASKED_CANDIDATE_CHARS_CJK`], since the model overshoots a stated one.
pub const MAX_CANDIDATE_CHARS_CJK: usize = 48;
pub const MAX_CANDIDATE_CHARS: usize = 60;
pub const ASKED_CANDIDATE_CHARS_CJK: usize = 40;
/// The reply being followed up is clipped to this many characters, the older replies to [`OLDER_REPLY_CHARS`].
const LAST_REPLY_CHARS: usize = 1800;
const OLDER_REPLY_CHARS: usize = 700;
/// Replies of the assistant the request reads (the last one and those before it).
const REPLIES: usize = 3;
/// The user's typed messages the language and register are read from (`REGISTER_MESSAGES`).
const REGISTER_MESSAGES: usize = 6;
/// A provider's message rides on the frame for a tooltip, never longer than this.
const DETAIL_CHARS: usize = 200;

/// The prompt-suggestion state of one lane.
#[derive(Debug)]
pub(super) struct Suggest {
    /// Pref `nextPromptSuggestions` as main tells it (`next_prompt_set`); on until told otherwise.
    pub enabled: bool,
    /// A window, phone or paired device shows the tab (`next_prompt_shown`); a tab nobody shows asks nothing.
    pub shown: bool,
    /// The person has a draft in the composer (`set_next_prompt_draft {empty: false}`).
    pub drafting: bool,
    /// Turns finished cleanly so far: the moment a suggestion is for.
    pub moment: u64,
    /// The moment the last request was made for (answered, failed or under way).
    pub asked: Option<u64>,
    /// Bumped by every cancel: an answer of an older epoch is dropped.
    pub epoch: u64,
    /// The running request's cancel switch.
    pub running: Option<watch::Sender<bool>>,
    /// The session's last suggestion (`NextPromptLast`), empty once a turn starts.
    pub last: Option<Value>,
    /// The model the last request ran on (`NextPromptModelUsed`).
    pub model: Option<Value>,
    /// Why the last request failed (`NextPromptUnavailable`) and the provider's words.
    pub unavailable: Option<(&'static str, Option<String>)>,
    /// Requests made since the lane opened.
    pub requests: u64,
    /// The sessions the main agent opened that still run or wait (`set_next_prompt_children`).
    pub children: Vec<Child>,
    pub ids: u64,
}

impl Default for Suggest {
    fn default() -> Self {
        Self {
            enabled: true,
            shown: true,
            drafting: false,
            moment: 0,
            asked: None,
            epoch: 0,
            running: None,
            last: None,
            model: None,
            unavailable: None,
            requests: 0,
            children: Vec::new(),
            ids: 0,
        }
    }
}

/// A session the main agent opened (`NextPromptChild`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Child {
    pub title: String,
    pub waiting: bool,
}

impl Suggest {
    /// Stops the running request, if any; its answer is dropped.
    pub fn cancel(&mut self) -> bool {
        self.epoch += 1;
        match self.running.take() {
            Some(cancel) => {
                let _ = cancel.send(true);
                // The moment it was for was never suggested: an emptied draft or a shown tab asks again.
                self.asked = None;
                true
            }
            None => false,
        }
    }

    /// Whether an automatic request may start now (`gateSuggestion`); `forced` asks past an unchanged moment.
    pub fn may_ask(&self, forced: bool) -> bool {
        self.enabled
            && self.shown
            && !self.drafting
            && self.running.is_none()
            && self.moment > 0
            && (forced || self.asked != Some(self.moment))
    }

    pub fn next_id(&mut self, tab: &str, at: u64) -> String {
        self.ids += 1;
        format!("{tab}-{at}-{}", self.ids)
    }

    /// `NextPromptState` (`get_next_prompt`, and the `next_prompt_config` frame without `last`).
    pub fn state(&self, with_last: bool) -> Value {
        let mut state = json!({
            "suggestions": self.enabled,
            // No inline completion on another backend: the renderer makes no `complete_inline` request.
            "inline": false,
            "legacyExtension": false,
            "requests": { "suggest": self.requests, "inline": 0 },
        });
        if let Some(model) = &self.model {
            state["model"] = model.clone();
        }
        if let Some((reason, detail)) = &self.unavailable {
            state["unavailable"] = json!(reason);
            if let Some(detail) = detail {
                state["detail"] = json!(detail);
            }
        }
        if with_last && let Some(last) = &self.last {
            state["last"] = last.clone();
        }
        state
    }
}

/// `{suggestions, inline}` of `next_prompt_set`: anything not a boolean reads as on (`normalizeNextPrompt`).
pub(super) fn enabled_of(params: &Value) -> bool {
    params
        .get("suggestions")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// `set_next_prompt_children`'s list, at most `MAX_NEXT_PROMPT_CHILDREN`.
pub(super) fn children_of(params: &Value) -> Vec<Child> {
    params
        .get("children")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let title = item.get("title")?.as_str()?.trim();
                    (!title.is_empty()).then(|| Child {
                        title: clip(title, 200),
                        waiting: item.get("waiting").and_then(Value::as_bool) == Some(true),
                    })
                })
                .take(20)
                .collect()
        })
        .unwrap_or_default()
}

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
            detail: (!detail.trim().is_empty()).then(|| clip(detail.trim(), DETAIL_CHARS)),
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

/// The fast helper role's account and model (an OMP account's too, through stock omp without the bridge), else, when
/// no role is set, the tab's own. A role that is set but cannot run is a [`Failure`], never the tab's account instead.
pub(super) fn helper(
    registry: &AdapterRegistry,
    accounts: &AccountRegistry,
    own: Own,
    cwd: PathBuf,
) -> Result<Helper, Failure> {
    let (adapter, chosen, role) = match fast_helper(registry, accounts) {
        FastHelper::Ready(adapter, chosen) => (adapter, chosen, "fastHelper"),
        FastHelper::Unavailable(failure) => return Err(failure),
        FastHelper::Unconfigured => {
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

/// `text` cut to `max` characters.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

use voice::{Register, SentMessages, hangul};

/// Korean, Chinese or Japanese script: a word is one or two characters there.
fn cjk(c: char) -> bool {
    hangul(c)
        || matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}')
}

/// The user's own typed messages, newest last: what the history holds as `user` minus Momo's own blocks.
fn typed(history: &[HistoryMessage]) -> Vec<&str> {
    history
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.content.trim())
        .filter(|text| !text.is_empty() && !text.starts_with('<') && !text.starts_with('/'))
        .collect()
}

/// Whether the user writes in Korean: most letters of their latest messages are Hangul.
pub(super) fn writes_korean(history: &[HistoryMessage]) -> bool {
    let typed = typed(history);
    let (mut korean, mut other) = (0usize, 0usize);
    for text in typed.iter().rev().take(REGISTER_MESSAGES) {
        for c in text.chars() {
            if hangul(c) {
                korean += 1;
            } else if c.is_alphabetic() {
                other += 1;
            }
        }
    }
    korean > 0 && korean * 2 >= other
}

/// The Korean register of the user's latest messages (`userRegister`): the majority over their latest
/// [`REGISTER_MESSAGES`] messages that end in one (each read on its first line, else its last); none on a tie.
fn register(history: &[HistoryMessage]) -> Option<Register> {
    let ends: Vec<&str> = typed(history)
        .into_iter()
        .rev()
        .filter_map(|text| {
            let first = text.lines().next().unwrap_or_default();
            let last = text.lines().last().unwrap_or_default();
            [first, last]
                .into_iter()
                .find(|line| voice::register_of(line).is_some())
        })
        .take(REGISTER_MESSAGES)
        .collect();
    voice::majority(ends)
}

/// The request for the moment `history` ends at, or none when there is no reply to follow up. It quotes the
/// assistant's replies only: an excerpt of the user's own words is re-asked as a new request by a small model.
pub(super) fn request(history: &[HistoryMessage], children: &[Child]) -> Option<String> {
    let replies: Vec<&str> = history
        .iter()
        .rev()
        .filter(|message| message.role == "assistant")
        .map(|message| message.content.trim())
        .filter(|text| !text.is_empty())
        .take(REPLIES)
        .collect();
    let last = history
        .iter()
        .rev()
        .find(|message| !message.content.trim().is_empty())?;
    if last.role != "assistant" || replies.is_empty() {
        return None;
    }
    let korean = writes_korean(history);
    let mut out = String::from(
        "You predict what the user will type next in a chat with a coding assistant. You do not answer, act or use \
         any tool; you only write the user's possible next messages.\n\n",
    );
    out.push_str("<user-style>\n");
    out.push_str(if korean {
        "language: Korean (write every line in Korean)\n"
    } else {
        "language: the language the user writes in (English when unsure)\n"
    });
    if korean {
        match register(history) {
            Some(Register::Polite) => {
                out.push_str("register: 존댓말 (polite, ending in 요 or 니다)\n")
            }
            Some(Register::Casual) => out.push_str("register: 반말 (casual, never 요 or 니다)\n"),
            None => {}
        }
    }
    out.push_str("</user-style>\n\n");
    if !children.is_empty() {
        out.push_str("<app-state>\n");
        for child in children.iter().take(8) {
            out.push_str(if child.waiting {
                "sessions-waiting-for-an-answer: "
            } else {
                "sessions-working-now: "
            });
            out.push_str(&child.title);
            out.push('\n');
        }
        out.push_str("</app-state>\n\n");
    }
    out.push_str("<assistant-replies oldest-first>\n");
    for (at, reply) in replies.iter().enumerate().rev() {
        let limit = if at == 0 {
            LAST_REPLY_CHARS
        } else {
            OLDER_REPLY_CHARS
        };
        out.push_str("<reply>\n");
        out.push_str(&clip(reply, limit));
        out.push_str("\n</reply>\n");
    }
    out.push_str("</assistant-replies>\n\n");
    let limit = if korean {
        format!("at most {ASKED_CANDIDATE_CHARS_CJK} characters")
    } else {
        "3 to 8 words".to_owned()
    };
    out.push_str(&format!(
        "Write exactly {MAX_CANDIDATES} different next messages the user would send to the assistant after the last \
         reply, one per line, best first. Each is in the user's own voice, addressed to the assistant, {limit}, a \
         concrete next step that follows from the last reply: never the assistant's words, never an offer or promise \
         of work, never a repeat of what the user already asked, nothing already done. If the last reply asks the \
         user to decide something, one line may answer it. Write only the {MAX_CANDIDATES} lines: no numbering, \
         quotes, labels or explanation."
    ));
    Some(out)
}

/// Windows-1252's byte for `c`, when it has one: what a UTF-8 text read as Windows-1252 shows.
fn cp1252(c: char) -> Option<u8> {
    const HIGH: [char; 27] = [
        '€', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', 'Ž', '‘', '’', '“', '”', '•',
        '–', '—', '˜', '™', 'š', '›', 'œ', 'ž', 'Ÿ',
    ];
    const BYTES: [u8; 27] = [
        0x80, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x91, 0x92,
        0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0x9B, 0x9C, 0x9E, 0x9F,
    ];
    match u32::from(c) {
        0..=0x7F | 0xA0..=0xFF => u8::try_from(u32::from(c)).ok(),
        _ => HIGH.iter().position(|h| *h == c).map(|at| BYTES[at]),
    }
}

/// UTF-8 spelled in Windows-1252 characters ("ì•Œê² ì–´" for "알겠어", `isUtf8Mojibake`): two or more whole three- or
/// four-byte sequences, or two-byte ones led by Â/Ã. The model writes it now and then; it is refused, never repaired.
fn mojibake(text: &str) -> bool {
    let bytes: Vec<Option<u8>> = text.chars().map(cp1252).collect();
    let continuation = |at: usize| matches!(bytes.get(at), Some(Some(0x80..=0xBF)));
    let mut found = 0;
    let mut at = 0;
    while at < bytes.len() {
        let width = match bytes[at] {
            Some(0xC2 | 0xC3) => 2,
            Some(0xE0..=0xEF) => 3,
            Some(0xF0..=0xF4) => 4,
            _ => 0,
        };
        if width > 0 && (1..width).all(|step| continuation(at + step)) {
            found += 1;
            at += width;
        } else {
            at += 1;
        }
    }
    found >= 2
}

/// A line in the assistant's voice (`isAssistantVoice`, conservative).
fn assistant_voice(line: &str) -> bool {
    const KO: [&str; 9] = [
        "드릴게요",
        "드릴까요",
        "드리겠습니다",
        "둘게요",
        "두겠습니다",
        "원하시면",
        "알려 주시면",
        "보신다면",
        "하신다면",
    ];
    if KO.iter().any(|word| line.contains(word)) {
        return true;
    }
    let lower = line.to_lowercase();
    if lower.starts_with("let me ") {
        return !(lower.starts_with("let me know") || lower.starts_with("let me see"));
    }
    [
        "i'll ",
        "i will ",
        "shall i",
        "would you like",
        "do you want me to",
    ]
    .iter()
    .any(|lead| lower.starts_with(lead))
}

/// `text` folded for comparison: letters and digits only, lowercase.
fn folded(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Keeps a line within its script's limit: whole, else its first sentence when that fits, else nothing. Never cut at a
/// comma or a word, which would send a different, unfinished request.
fn fit(line: &str) -> Option<String> {
    let max = if line.chars().any(cjk) {
        MAX_CANDIDATE_CHARS_CJK
    } else {
        MAX_CANDIDATE_CHARS
    };
    if line.chars().count() <= max {
        return Some(line.to_owned());
    }
    let end = line
        .char_indices()
        .find(|(_, c)| matches!(c, '.' | '?' | '!' | '。' | '？' | '！'))
        .map(|(at, c)| at + c.len_utf8())?;
    let first = line[..end].trim();
    (first.chars().count() <= max && !first.is_empty()).then(|| first.to_owned())
}

/// The model's reply → up to [`MAX_CANDIDATES`] one-line candidates, best first, deduplicated (`cleanCandidates` in
/// small). A line in the assistant's voice, naming the request's own tags or over the limit is dropped; a Korean line
/// is held to the user's register (`matchRegister`: a casual user's polite end becomes 반말 or the line goes), and a
/// line restating a message the user already sent (`SentMessages.isCopy`) is dropped.
pub(super) fn candidates(reply: &str, history: &[HistoryMessage]) -> Vec<String> {
    let typed = typed(history);
    let sent = SentMessages::new(typed.iter().copied());
    let register = register(history);
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in reply.lines() {
        let mut line = raw.trim();
        line = line
            .trim_start_matches(['-', '*', '•', '·', '>'])
            .trim_start();
        // A numbered line ("1." "2)") loses its number.
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && digits < 3 && line[digits..].starts_with(['.', ')', ':']) {
            line = line[digits + 1..].trim_start();
        }
        let line = line
            .trim_matches(|c: char| {
                matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '「' | '」')
            })
            .trim();
        if line.is_empty()
            || line.contains('<')
            || line.contains("app-state")
            || line.contains("user-style")
            || line.ends_with(':')
            || assistant_voice(line)
            || mojibake(line)
        {
            continue;
        }
        // Before the length limit: 반말 is shorter, so a converted line may fit where the polite one did not.
        let Some(line) = voice::match_register(line, register).and_then(|line| fit(&line)) else {
            continue;
        };
        let key = folded(&line);
        if key.is_empty() || seen.contains(&key) || sent.is_copy(&line) {
            continue;
        }
        seen.push(key);
        out.push(line);
        if out.len() == MAX_CANDIDATES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(pairs: &[(&str, &str)]) -> Vec<HistoryMessage> {
        pairs
            .iter()
            .map(|(role, content)| HistoryMessage {
                role: (*role).to_owned(),
                content: (*content).to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_request_follows_the_last_reply_and_never_quotes_the_user() {
        let history = said(&[
            ("user", "로그인 버그 고쳐줘"),
            (
                "assistant",
                "로그인 폼의 검증 순서를 고쳤습니다. 테스트도 통과합니다.",
            ),
        ]);
        let request = request(&history, &[]).expect("a reply to follow up");
        assert!(request.contains("language: Korean"));
        assert!(request.contains("register: 반말"));
        assert!(request.contains("검증 순서를 고쳤습니다"));
        assert!(!request.contains("로그인 버그 고쳐줘"), "{request}");
        assert!(request.contains(&format!("at most {ASKED_CANDIDATE_CHARS_CJK} characters")));
    }

    #[test]
    fn no_request_without_a_reply_to_follow() {
        assert!(request(&said(&[("user", "hello")]), &[]).is_none());
        assert!(request(&[], &[]).is_none());
        // The user already wrote again: the reply is not the moment's last word.
        let history = said(&[("user", "a"), ("assistant", "b"), ("user", "c")]);
        assert!(request(&history, &[]).is_none());
    }

    #[test]
    fn an_english_conversation_asks_in_its_own_language() {
        let history = said(&[
            ("user", "fix the login bug"),
            ("assistant", "Fixed the validation order."),
        ]);
        let request = request(
            &history,
            &[Child {
                title: "Review PR".into(),
                waiting: true,
            }],
        )
        .unwrap();
        assert!(request.contains("the language the user writes in"));
        assert!(!request.contains("register:"));
        assert!(request.contains("sessions-waiting-for-an-answer: Review PR"));
    }

    #[test]
    fn registers_follow_the_majority_of_the_users_endings() {
        let polite = said(&[
            ("user", "이거 확인해 주세요"),
            ("user", "고마워요"),
            ("user", "테스트 돌려줘"),
        ]);
        assert_eq!(register(&polite), Some(Register::Polite));
        let casual = said(&[("user", "이거 확인해줘"), ("user", "테스트 돌려봐")]);
        assert_eq!(register(&casual), Some(Register::Casual));
        assert_eq!(register(&said(&[("user", "README")])), None);
    }

    #[test]
    fn candidates_are_cleaned_ranked_and_capped() {
        let history = said(&[("user", "Run the tests"), ("assistant", "Done.")]);
        let reply = "1. Run the tests\n- \"Open a PR for this\"\n2) I'll deploy it now\n\n* Check the CI logs\n\
                     Check the CI logs\nWhat about the docs?\nOne more extra line";
        assert_eq!(
            candidates(reply, &history),
            vec![
                "Open a PR for this",
                "Check the CI logs",
                "What about the docs?"
            ]
        );
    }

    #[test]
    fn an_overlong_candidate_keeps_its_first_sentence_or_goes() {
        let history = said(&[("assistant", "ok")]);
        let long = format!("Ship it. {}", "word ".repeat(20));
        assert_eq!(candidates(&long, &history), vec!["Ship it."]);
        let no_stop = "word ".repeat(20);
        assert!(candidates(&no_stop, &history).is_empty());
        let korean = "가".repeat(MAX_CANDIDATE_CHARS_CJK + 1);
        assert!(candidates(&korean, &history).is_empty());
        let fits = "가".repeat(MAX_CANDIDATE_CHARS_CJK);
        assert_eq!(candidates(&fits, &history), vec![fits.clone()]);
    }

    #[test]
    fn assistant_voice_lines_are_dropped() {
        let history = said(&[("assistant", "ok")]);
        let reply = "테스트 결과 알려드릴게요\nWould you like me to continue?\nLet me know the result\n로그 보여줘";
        assert_eq!(
            candidates(reply, &history),
            vec!["Let me know the result", "로그 보여줘"]
        );
    }

    #[test]
    fn mojibake_lines_are_refused_and_real_latin_text_is_not() {
        assert!(mojibake("ì•Œê² ì–´ í™•ì¸"));
        for clean in ["„Straße“", "café…", "ação", "로그 보여줘", "Ship it."] {
            assert!(!mojibake(clean), "{clean}");
        }
        let history = said(&[("assistant", "ok")]);
        assert_eq!(
            candidates(
                "ì•Œê² ì–´ í™•ì¸
로그 보여줘",
                &history
            ),
            vec!["로그 보여줘"]
        );
    }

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
    fn the_gate_asks_once_per_moment_unless_forced() {
        let mut suggest = Suggest::default();
        assert!(!suggest.may_ask(false), "no finished turn yet");
        suggest.moment = 1;
        assert!(suggest.may_ask(false));
        suggest.asked = Some(1);
        assert!(!suggest.may_ask(false));
        assert!(suggest.may_ask(true));
        suggest.drafting = true;
        assert!(!suggest.may_ask(true));
        suggest.drafting = false;
        suggest.shown = false;
        assert!(!suggest.may_ask(true));
        suggest.shown = true;
        suggest.enabled = false;
        assert!(!suggest.may_ask(true));
    }

    #[test]
    fn settings_and_children_read_as_the_contracts_say() {
        assert!(enabled_of(&json!({})));
        assert!(!enabled_of(&json!({ "suggestions": false })));
        assert!(enabled_of(&json!({ "suggestions": "no" })));
        let children = children_of(
            &json!({ "children": [{ "title": " A " , "waiting": true }, { "title": "" }, { "x": 1 }] }),
        );
        assert_eq!(
            children,
            vec![Child {
                title: "A".into(),
                waiting: true
            }]
        );
        let state = Suggest::default().state(true);
        assert_eq!(state["suggestions"], true);
        assert_eq!(state["inline"], false);
        assert_eq!(state["requests"]["suggest"], 0);
        assert!(state.get("last").is_none());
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
