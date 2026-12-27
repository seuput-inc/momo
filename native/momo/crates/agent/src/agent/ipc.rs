//! The process-wide [`AgentBackendService`] and its core JSON-RPC handlers: a tab's saved conversation, read before
//! its lane starts (`agent.persistedHistory`, `agent.keepSavedSession`).

use crate::relock::{Relock, RelockRw};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use serde::Deserialize;
use serde_json::Value;

use super::registry::AdapterRegistry;
use super::service::AgentBackendService;
use super::types::BackendId;
use crate::server::{Answer, Call, Fault, Registry, Reply};

static SERVICE: LazyLock<RwLock<Option<Arc<AgentBackendService>>>> =
    LazyLock::new(|| RwLock::new(None));

/// Configures the shared production [`AgentBackendService`] to store profile-scoped session
/// journals under `<user_data>/agent-journals`, and the CLI tabs' prompt history in `<user_data>` (`prompt_history`).
pub fn configure_profile_dir(user_data: &Path) {
    super::prompt_history::configure(user_data);
    let service = Arc::new(AgentBackendService::new(Arc::new(
        AdapterRegistry::with_local_tools_in(user_data.join("agent-journals")),
    )));
    let mut guard = SERVICE.rewrite();
    *guard = Some(service);
}

/// Install an isolated process's test adapters without starting a real provider.
#[cfg(feature = "test-support")]
pub fn set_shared_adapters_for_test(adapters: Arc<AdapterRegistry>) {
    *SERVICE.rewrite() = Some(Arc::new(AgentBackendService::new(adapters)));
}

/// Shared process-wide [`AgentBackendService`] backed by all concrete adapters.
pub fn shared_service() -> Arc<AgentBackendService> {
    if let Some(existing) = SERVICE.reread().as_ref() {
        return Arc::clone(existing);
    }
    let mut guard = SERVICE.rewrite();
    Arc::clone(guard.get_or_insert_with(|| {
        Arc::new(AgentBackendService::new(Arc::new(
            AdapterRegistry::with_local_tools(),
        )))
    }))
}

/// Registers `agent.*` JSON-RPC methods on the core [`Registry`].
pub fn register(registry: &mut Registry) {
    registry.add("agent.persistedHistory", rpc_persisted_history);
    registry.add("agent.keepSavedSession", rpc_keep_saved_session);
    super::prompt_history::register(registry);
}

/// R16 B2a: The stock session files open tabs saved (main names each one it may later read without a running omp).
static SAVED_SESSIONS: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);
/// R16 B2a: What those files held when their isolated account was removed (its profile, files and all, is deleted
/// next), read in their place from then on, so the tab's switch to another account still carries its conversation.
static REMOVED_SESSIONS: LazyLock<Mutex<HashMap<String, Kept>>> = LazyLock::new(Mutex::default);

/// A removed account's saved session as kept: its trailing messages, and the report ids it journaled (none when its
/// file could not be read then), which a switch of its tab takes as held.
struct Kept {
    tail: Vec<Value>,
    mail: Option<Vec<String>>,
}

/// `agent.keepSavedSession {sessionPath}`: a tab's saved stock session file, kept readable if its account's isolated
/// profile is removed ([`keep_saved_sessions_under`]).
fn rpc_keep_saved_session(call: Call) -> Answer {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Params {
        session_path: String,
    }
    let params = call.params::<Params>();
    Box::pin(async move {
        keep_saved_session(params?.session_path);
        Reply::json(&serde_json::json!({}))
    })
}

pub fn keep_saved_session(path: String) {
    if path.ends_with(".jsonl") {
        SAVED_SESSIONS.relock().insert(path);
    }
}

/// R16 B2a: Before an isolated account's profile `dir` is deleted, the tails of the open tabs' saved sessions inside it
/// are kept in memory for `agent.persistedHistory`. Credentials and files still go; only the tail a switch reads stays.
pub fn keep_saved_sessions_under(dir: &Path) {
    let canonical = dir.canonicalize().ok();
    let inside: Vec<String> = SAVED_SESSIONS
        .relock()
        .iter()
        .filter(|path| {
            let path = Path::new(path.as_str());
            path.starts_with(dir)
                || canonical
                    .as_deref()
                    .is_some_and(|dir| path.canonicalize().is_ok_and(|path| path.starts_with(dir)))
        })
        .cloned()
        .collect();
    for path in inside {
        let tail = crate::agent::stock_tail::stock_session_tail(&path);
        let mail = crate::agent::stock_tail::stock_session_mail(&path).ok();
        REMOVED_SESSIONS.relock().insert(path, Kept { tail, mail });
    }
}

/// The report ids a saved stock session journaled (its `momo.mail` entries' `details.id`, the whole file): as kept
/// when its account was removed, else from its file. An error when they cannot be read, never an empty answer.
pub fn saved_session_mail(path: &str) -> std::io::Result<Vec<String>> {
    if let Some(kept) = REMOVED_SESSIONS.relock().get(path) {
        return kept.mail.clone().ok_or_else(|| {
            std::io::Error::other(
                "The session's reports could not be read before its account was removed",
            )
        });
    }
    crate::agent::stock_tail::stock_session_mail(path)
}

/// A saved stock session's trailing messages: as kept when its account was removed, else from its file.
pub fn saved_session_messages(path: &str) -> Vec<Value> {
    if let Some(kept) = REMOVED_SESSIONS.relock().get(path) {
        return kept.tail.clone();
    }
    crate::agent::stock_tail::stock_session_tail(path)
}

/// `agent.persistedHistory {resumeHandle?, sessionPath?}` → `{messages}`: R16 B2, the saved conversation of a tab that
/// has not started (its account was disabled or removed first), so a switch to another account carries it. A non-OMP
/// tab is read from its journal, a stock OMP tab from its session file (`.jsonl` only); nothing saved reads empty.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PersistedHistoryRequest {
    resume_handle: Option<super::types::ResumeHandle>,
    session_path: Option<String>,
}

fn rpc_persisted_history(call: Call) -> Answer {
    Box::pin(async move {
        let request: PersistedHistoryRequest = call
            .params::<Option<PersistedHistoryRequest>>()?
            .unwrap_or_default();
        let registry = Arc::clone(shared_service().registry());
        let messages = tokio::task::spawn_blocking(move || {
            if let Some(handle) = request
                .resume_handle
                .filter(|h| h.backend != BackendId::Omp)
            {
                return registry.persisted_messages(&handle);
            }
            request
                .session_path
                .filter(|path| path.ends_with(".jsonl"))
                .map(|path| saved_session_messages(&path))
                .unwrap_or_default()
        })
        .await
        .map_err(|error| Fault::new("internal", error.to_string()))?;
        Reply::json(&serde_json::json!({ "messages": messages }))
    })
}
