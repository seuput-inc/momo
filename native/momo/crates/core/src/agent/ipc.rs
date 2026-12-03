//! Direct `Route::Core` IPC and core JSON-RPC handlers for [`AgentBackendService`].
//!
//! Serves `agent:list-backends`, `agent:detect-backends`, `agent:resolve-backend`, and
//! `agent:health-check` directly inside `momo-core` (`tauri-shell -> momo-core`, zero Node
//! main hop), plus matching core RPC methods (`agent.listBackends`, `agent.detectBackends`,
//! `agent.resolveBackend`, `agent.healthCheck`).

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex, RwLock};

use serde::Deserialize;
use serde_json::Value;

use super::registry::AdapterRegistry;
use super::service::{
    AgentBackendService, DetectBackendsRequest, ResolveBackendRequest, redact_secrets,
};
use super::types::{AgentError, BackendId};
use crate::ipc::{Handled, IpcContext};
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
    let mut guard = SERVICE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(service);
}

/// Shared process-wide [`AgentBackendService`] backed by all concrete adapters.
pub fn shared_service() -> Arc<AgentBackendService> {
    if let Some(existing) = SERVICE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
    {
        return Arc::clone(existing);
    }
    let mut guard = SERVICE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    Arc::clone(guard.get_or_insert_with(|| {
        Arc::new(AgentBackendService::new(Arc::new(
            AdapterRegistry::with_local_tools(),
        )))
    }))
}

/// Registers `agent.*` JSON-RPC methods on the core [`Registry`].
pub fn register(registry: &mut Registry) {
    registry.add("agent.listBackends", rpc_list_backends);
    registry.add("agent.detectBackends", rpc_detect_backends);
    registry.add("agent.resolveBackend", rpc_resolve_backend);
    registry.add("agent.healthCheck", rpc_health_check);
    registry.add("agent.persistedHistory", rpc_persisted_history);
    registry.add("agent.keepSavedSession", rpc_keep_saved_session);
    super::prompt_history::register(registry);
}

/// R16 B2a: The stock session files open tabs saved (main names each one it may later read without a running omp).
static SAVED_SESSIONS: LazyLock<Mutex<BTreeSet<String>>> = LazyLock::new(Mutex::default);
/// R16 B2a: What those files held when their isolated account was removed (its profile, files and all, is deleted
/// next), read in their place from then on, so the tab's switch to another account still carries its conversation.
static REMOVED_SESSIONS: LazyLock<Mutex<HashMap<String, Vec<Value>>>> =
    LazyLock::new(Mutex::default);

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

pub(crate) fn keep_saved_session(path: String) {
    if path.ends_with(".jsonl") {
        SAVED_SESSIONS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path);
    }
}

/// R16 B2a: Before an isolated account's profile `dir` is deleted, the tails of the open tabs' saved sessions inside it
/// are kept in memory for `agent.persistedHistory`. Credentials and files still go; only the tail a switch reads stays.
pub(crate) fn keep_saved_sessions_under(dir: &Path) {
    let canonical = dir.canonicalize().ok();
    let inside: Vec<String> = SAVED_SESSIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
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
        let tail = crate::sidecar::stock_session_tail(&path);
        REMOVED_SESSIONS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path, tail);
    }
}

/// A saved stock session's trailing messages: as kept when its account was removed, else from its file.
pub(crate) fn saved_session_messages(path: &str) -> Vec<Value> {
    if let Some(kept) = REMOVED_SESSIONS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
    {
        return kept.clone();
    }
    crate::sidecar::stock_session_tail(path)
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
    let request: PersistedHistoryRequest = match call.params::<Option<PersistedHistoryRequest>>() {
        Ok(req) => req.unwrap_or_default(),
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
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

#[derive(Deserialize)]
#[serde(untagged)]
enum HealthCheckArg {
    Wrapped { backend: BackendId },
    Direct(BackendId),
}

impl HealthCheckArg {
    fn into_backend(self) -> BackendId {
        match self {
            Self::Wrapped { backend } | Self::Direct(backend) => backend,
        }
    }
}

fn map_agent_error(error: AgentError) -> Fault {
    Fault::new(error.code(), redact_secrets(&error.to_string()))
}

fn parse_optional_arg<T>(args: &[Value], fallback: T) -> Result<T, Fault>
where
    T: for<'de> Deserialize<'de>,
{
    match args.first() {
        None | Some(Value::Null) => Ok(fallback),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|error| Fault::new("invalid_params", error.to_string())),
    }
}

fn parse_health_check_backend(args: &[Value]) -> Result<BackendId, Fault> {
    let Some(arg) = args.first().filter(|v| !v.is_null()) else {
        return Err(Fault::new(
            "invalid_params",
            "health-check requires a backend identifier",
        ));
    };
    serde_json::from_value::<HealthCheckArg>(arg.clone())
        .map(HealthCheckArg::into_backend)
        .map_err(|error| Fault::new("invalid_params", error.to_string()))
}

fn to_ipc_value<T: serde::Serialize>(value: &T) -> Result<Option<Value>, Fault> {
    serde_json::to_value(value)
        .map(Some)
        .map_err(|error| Fault::new("internal", error.to_string()))
}

// ---- direct core IPC handlers (`crates/core/src/ipc/mod.rs`) ----

pub(crate) fn ipc_list_backends(_ctx: IpcContext, _args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let response = shared_service().list_backends().await;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_detect_backends(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let request = parse_optional_arg(&args, DetectBackendsRequest::default())?;
        let response = shared_service().detect_backends_with(&request).await;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_resolve_backend(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let request = parse_optional_arg(&args, ResolveBackendRequest::default())?;
        let response = shared_service()
            .resolve_backend(&request)
            .await
            .map_err(map_agent_error)?;
        to_ipc_value(&response)
    })
}

pub(crate) fn ipc_health_check(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let backend = parse_health_check_backend(&args)?;
        let response = shared_service()
            .health_check(backend)
            .await
            .map_err(map_agent_error)?;
        to_ipc_value(&response)
    })
}

// ---- core JSON-RPC methods (`agent.*`) ----

fn rpc_list_backends(_call: Call) -> Answer {
    Box::pin(async move {
        let response = shared_service().list_backends().await;
        Reply::json(&response)
    })
}

fn rpc_detect_backends(call: Call) -> Answer {
    let request: DetectBackendsRequest = match call.params::<Option<DetectBackendsRequest>>() {
        Ok(req) => req.unwrap_or_default(),
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let response = shared_service().detect_backends_with(&request).await;
        Reply::json(&response)
    })
}

fn rpc_resolve_backend(call: Call) -> Answer {
    let request: ResolveBackendRequest = match call.params::<Option<ResolveBackendRequest>>() {
        Ok(req) => req.unwrap_or_default(),
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    Box::pin(async move {
        let response = shared_service()
            .resolve_backend(&request)
            .await
            .map_err(map_agent_error)?;
        Reply::json(&response)
    })
}

fn rpc_health_check(call: Call) -> Answer {
    let arg: HealthCheckArg = match call.params() {
        Ok(arg) => arg,
        Err(fault) => return Box::pin(async move { Err(fault) }),
    };
    let backend = arg.into_backend();
    Box::pin(async move {
        let response = shared_service()
            .health_check(backend)
            .await
            .map_err(map_agent_error)?;
        Reply::json(&response)
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::agent::types::{DirectApiProvider, ProviderCliKind};
    use crate::ipc::Caller;

    fn test_ctx() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".to_owned(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[tokio::test]
    async fn ipc_list_and_detect_return_all_registered_backends() {
        let listed = ipc_list_backends(test_ctx(), vec![])
            .await
            .expect("list_backends succeeds")
            .expect("list_backends returns JSON payload");
        let backends = listed["backends"].as_array().expect("backends is an array");
        assert!(backends.len() >= 8);
        assert!(listed["defaultPreferenceOrder"].is_array());

        let detected = ipc_detect_backends(
            test_ctx(),
            vec![json!({ "probeVersions": false, "timeoutMs": 500 })],
        )
        .await
        .expect("detect_backends succeeds")
        .expect("detect_backends returns JSON payload");
        assert_eq!(
            detected["backends"].as_array().unwrap().len(),
            backends.len()
        );
        assert!(detected["scannedAtMs"].as_u64().unwrap_or(0) > 0);
    }

    #[tokio::test]
    async fn ipc_resolve_and_health_check_validate_arguments_and_serialize_wire_contract() {
        // Resolve without requiring install succeeds deterministically for Direct API.
        let resolved = ipc_resolve_backend(
            test_ctx(),
            vec![json!({
                "preferred": { "kind": "direct_api", "provider": "anthropic" },
                "requireInstalled": false,
                "allowFallback": false
            })],
        )
        .await
        .expect("resolve_backend succeeds")
        .expect("resolve_backend returns JSON payload");
        assert_eq!(resolved["backend"]["kind"], "direct_api");
        assert_eq!(resolved["backend"]["provider"], "anthropic");
        assert_eq!(resolved["fallbackUsed"], false);

        // Health check accepts both bare BackendId and { backend: BackendId }.
        let direct_arg = serde_json::to_value(BackendId::DirectApi(DirectApiProvider::OpenAi))
            .expect("serialize backend id");
        let health = ipc_health_check(test_ctx(), vec![direct_arg])
            .await
            .expect("health_check direct succeeds")
            .expect("health_check returns JSON payload");
        assert_eq!(health["backend"]["provider"], "open_ai");
        assert!(health["checkedAtMs"].as_u64().unwrap_or(0) > 0);

        let wrapped = ipc_health_check(
            test_ctx(),
            vec![json!({ "backend": { "kind": "provider_cli", "provider": "claude_code" } })],
        )
        .await
        .expect("health_check wrapped succeeds")
        .expect("health_check returns JSON payload");
        assert_eq!(
            wrapped["backend"],
            serde_json::to_value(BackendId::ProviderCli(ProviderCliKind::ClaudeCode)).unwrap()
        );

        // Missing argument returns invalid_params.
        let err = ipc_health_check(test_ctx(), vec![])
            .await
            .expect_err("missing backend must fail");
        assert_eq!(err.code, "invalid_params");
    }
}
