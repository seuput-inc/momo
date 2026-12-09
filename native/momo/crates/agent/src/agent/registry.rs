//! Backend registry, installed-provider discovery model, and capability fallback rules.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use super::adapter::AgentAdapter;
use super::backends::{
    AntigravityCliAdapter, ClaudeCliAdapter, CodexCliAdapter, DirectApiAdapter, NoopToolExecutor,
    ToolExecutor,
};
use super::journal::JournalStore;
use super::omp_adapter::OmpAdapter;
use super::tools::LocalToolExecutor;
use super::types::{
    AgentError, BackendId, BackendKind, CapabilityGap, CapabilityRequirements, DirectApiProvider,
    DiscoverySource, InstallStatus, InstalledBackend, ProviderCliKind, RequiredCapabilities,
};

/// Default resolution precedence when no explicit backend is requested.
///
/// Structured Provider CLIs come first, followed by OMP, native Direct API providers, and finally
/// the universal Generic PTY fallback.
pub const DEFAULT_PREFERENCE_ORDER: &[BackendId] = &[
    BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
    BackendId::ProviderCli(ProviderCliKind::Codex),
    BackendId::Omp,
    BackendId::ProviderCli(ProviderCliKind::Antigravity),
    BackendId::DirectApi(DirectApiProvider::Anthropic),
    BackendId::DirectApi(DirectApiProvider::OpenAi),
    BackendId::DirectApi(DirectApiProvider::Google),
    BackendId::DirectApi(DirectApiProvider::OpenRouter),
    BackendId::DirectApi(DirectApiProvider::OpenAiCompatible),
    BackendId::ProviderCli(ProviderCliKind::GenericPty),
];

/// Caller constraints passed to [`AdapterRegistry::resolve`] or [`AdapterRegistry::resolve_with_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionRequest {
    pub preferred: Option<BackendId>,
    pub preferred_kind: Option<BackendKind>,
    pub required: CapabilityRequirements,
    pub allow_fallback: bool,
    pub require_installed: bool,
}

impl Default for ResolutionRequest {
    fn default() -> Self {
        Self {
            preferred: None,
            preferred_kind: None,
            required: CapabilityRequirements::default(),
            allow_fallback: true,
            require_installed: true,
        }
    }
}

impl ResolutionRequest {
    pub fn for_backend(backend: BackendId) -> Self {
        Self {
            preferred: Some(backend),
            ..Self::default()
        }
    }

    pub fn for_kind(kind: BackendKind) -> Self {
        Self {
            preferred_kind: Some(kind),
            ..Self::default()
        }
    }

    pub fn requiring(mut self, required: CapabilityRequirements) -> Self {
        self.required = required;
        self
    }

    pub fn strict(mut self) -> Self {
        self.allow_fallback = false;
        self
    }

    pub fn skip_install_check(mut self) -> Self {
        self.require_installed = false;
        self
    }
}

/// Diagnostic reason why a candidate backend was passed over during resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    NotRegistered,
    KindMismatch,
    NotInstalled(InstallStatus),
    MissingCapabilities(Vec<&'static str>),
}

/// One candidate evaluated and skipped before resolution succeeded or failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedCandidate {
    pub backend: BackendId,
    pub reason: SkipReason,
}

/// Successful backend selection returned by [`AdapterRegistry`].
pub struct ResolutionOutcome {
    pub adapter: Arc<dyn AgentAdapter>,
    pub backend: BackendId,
    pub fallback_used: bool,
    pub skipped: Vec<SkippedCandidate>,
}

impl fmt::Debug for ResolutionOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolutionOutcome")
            .field("backend", &self.backend)
            .field("fallback_used", &self.fallback_used)
            .field("skipped", &self.skipped)
            .finish()
    }
}

/// The pre-flight check of a request needing `required` on `backend`, before any tab, worktree or prompt exists for
/// it: `Err` names what `backend` lacks and which of `candidates` (in their order) provide all of it.
pub fn preflight(
    backend: BackendId,
    required: &RequiredCapabilities,
    candidates: impl IntoIterator<Item = BackendId>,
) -> Result<(), CapabilityGap> {
    let missing = required.missing_on(backend);
    if missing.is_empty() {
        return Ok(());
    }
    Err(CapabilityGap {
        backend,
        missing,
        supported_by: candidates
            .into_iter()
            .filter(|candidate| required.missing_on(*candidate).is_empty())
            .collect(),
    })
}

/// Selects the highest-precedence available discovery record for `backend`.
///
/// Mirrors the user-install-first rule: `UserInstall` beats `ManagedCopy`, which beats
/// `EnvironmentCredentials` and `Builtin`.
pub fn select_preferred_install(
    candidates: &[InstalledBackend],
    backend: BackendId,
) -> Option<&InstalledBackend> {
    candidates
        .iter()
        .filter(|entry| entry.backend == backend && entry.is_available())
        .max_by_key(|entry| entry.source.map_or(0, DiscoverySource::priority))
}

/// Summarizes the effective [`InstallStatus`] of `backend` from a discovery snapshot.
pub fn discovery_status_for(candidates: &[InstalledBackend], backend: BackendId) -> InstallStatus {
    if select_preferred_install(candidates, backend).is_some() {
        return InstallStatus::Available;
    }
    candidates
        .iter()
        .find(|entry| entry.backend == backend)
        .map_or(InstallStatus::Missing, |entry| entry.status)
}

/// Default profile-scoped directory for Direct API JSONL session journals when an explicit
/// `userData` path has not yet been provided by the host shell.
///
/// Under `#[cfg(test)]`, always resolves into an isolated per-process temp directory so unit
/// tests can never leak ghost session journals into the user's real Momo profile.
pub fn default_profile_journal_dir() -> PathBuf {
    #[cfg(any(test, feature = "test-support"))]
    {
        std::env::temp_dir().join(format!("momo-test-agent-journals-{}", std::process::id()))
    }
    #[cfg(not(any(test, feature = "test-support")))]
    {
        #[cfg(windows)]
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(appdata).join("momo").join("agent-journals");
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("momo")
                .join("agent-journals");
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(xdg).join("momo").join("agent-journals");
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("momo")
                .join("agent-journals");
        }
        std::env::temp_dir().join("momo-agent-journals")
    }
}

/// Central registry owning registered [`AgentAdapter`] instances and deterministic selection rules.
pub struct AdapterRegistry {
    adapters: BTreeMap<BackendId, Arc<dyn AgentAdapter>>,
    preference_order: Vec<BackendId>,
    /// The profile's session journals every non-OMP adapter writes (`with_default_backends_and_tools_and_journal`).
    journal_store: Option<Arc<JournalStore>>,
}

impl Default for AdapterRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AdapterRegistry {
    pub fn new() -> Self {
        Self {
            adapters: BTreeMap::new(),
            preference_order: DEFAULT_PREFERENCE_ORDER.to_vec(),
            journal_store: None,
        }
    }

    /// Builds a registry pre-populated with every concrete backend adapter
    /// (`ClaudeCliAdapter`, `CodexCliAdapter`, `AntigravityCliAdapter`, all four
    /// `DirectApiAdapter` providers backed by [`NoopToolExecutor`], and the
    /// [`OmpAdapterContract`] slot).
    pub fn with_default_backends() -> Self {
        Self::with_default_backends_and_tools(Arc::new(NoopToolExecutor))
    }

    /// Builds a default backend registry whose Direct LLM API adapters are wired to the built-in
    /// workspace-rooted [`LocalToolExecutor`] and the default profile-scoped [`JournalStore`].
    pub fn with_local_tools() -> Self {
        Self::with_local_tools_in(default_profile_journal_dir())
    }

    /// Builds a production backend registry whose Direct LLM API adapters are wired to the built-in
    /// workspace-rooted [`LocalToolExecutor`] and a profile-scoped [`JournalStore`] under `journal_dir`.
    pub fn with_local_tools_in(journal_dir: impl Into<PathBuf>) -> Self {
        let store = Arc::new(JournalStore::new(journal_dir));
        Self::with_default_backends_and_tools_and_journal(
            Arc::new(LocalToolExecutor::new()),
            Some(store),
        )
    }

    /// Builds a default backend registry wired with a custom [`ToolExecutor`] for Direct LLM API
    /// sessions (Stage 2B/2C local/MCP tool execution hook).
    pub fn with_default_backends_and_tools(tool_executor: Arc<dyn ToolExecutor>) -> Self {
        Self::with_default_backends_and_tools_and_journal(tool_executor, None)
    }

    /// Builds a default backend registry wired with a custom [`ToolExecutor`] and optional
    /// [`JournalStore`] shared across all Direct LLM API adapters.
    pub fn with_default_backends_and_tools_and_journal(
        tool_executor: Arc<dyn ToolExecutor>,
        journal_store: Option<Arc<JournalStore>>,
    ) -> Self {
        let mut registry = Self::new();
        let mut claude = ClaudeCliAdapter::new();
        let mut codex = CodexCliAdapter::new();
        let mut antigravity = AntigravityCliAdapter::new();
        if let Some(store) = &journal_store {
            claude = claude.with_journal_store(Arc::clone(store));
            codex = codex.with_journal_store(Arc::clone(store));
            antigravity = antigravity.with_journal_store(Arc::clone(store));
        }
        registry.register(Arc::new(claude));
        registry.register(Arc::new(codex));
        registry.register(Arc::new(antigravity));
        registry.register(Arc::new(OmpAdapter::new()));
        for provider in [
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenAi,
            DirectApiProvider::Google,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::OpenAiCompatible,
        ] {
            let mut adapter = DirectApiAdapter::new(provider, Arc::clone(&tool_executor));
            if let Some(store) = &journal_store {
                adapter = adapter.with_journal_store(Arc::clone(store));
            }
            registry.register(Arc::new(adapter));
        }
        registry.journal_store = journal_store;
        registry
    }

    /// R16 B2: The conversation a non-OMP session journaled, read without starting it (a tab whose account went away
    /// before it ever started still hands its conversation to the next account): stock OMP transcript messages, empty
    /// when there is no journal. The journal id is the one the adapter writes: `direct:<id>` for Direct API, the hashed
    /// CLI id otherwise.
    pub fn persisted_messages(
        &self,
        handle: &super::types::ResumeHandle,
    ) -> Vec<serde_json::Value> {
        let Some(store) = &self.journal_store else {
            return Vec::new();
        };
        let Some(journal_id) = Self::journal_id(handle.backend, &handle.native_id) else {
            return Vec::new();
        };
        if !store.exists(&journal_id).unwrap_or(false) {
            return Vec::new();
        }
        store
            .load(&journal_id)
            .ok()
            .filter(|snapshot| snapshot.backend.is_none_or(|b| b == handle.backend))
            .map(|snapshot| {
                super::journal::conversation_messages_to_omp_transcript_with_timestamps(
                    snapshot.messages,
                    &snapshot.message_timestamps,
                )
            })
            .unwrap_or_default()
    }

    pub fn journal_id(backend: BackendId, session: &str) -> Option<String> {
        match backend {
            BackendId::Omp => None,
            BackendId::DirectApi(_) => {
                Some(super::journal::parse_direct_journal_id(session).to_owned())
            }
            backend => Some(super::journal::cli_journal_id(backend, session)),
        }
    }

    pub fn journal_store(&self) -> Option<&JournalStore> {
        self.journal_store.as_deref()
    }

    /// [`preflight`] against this registry's adapters: the backend's own adapter answers what it supports
    /// ([`AgentAdapter::supports`]), and the alternatives named are the registered ones in preference order.
    pub fn preflight(
        &self,
        backend: BackendId,
        required: &RequiredCapabilities,
    ) -> Result<(), CapabilityGap> {
        let lacking: Vec<_> = required
            .0
            .iter()
            .copied()
            .filter(|cap| {
                self.get(backend)
                    .is_none_or(|adapter| !adapter.supports(*cap))
            })
            .collect();
        if lacking.is_empty() {
            return Ok(());
        }
        let supported_by = self
            .preference_order
            .iter()
            .copied()
            .filter(|candidate| {
                self.get(*candidate)
                    .is_some_and(|adapter| required.0.iter().all(|cap| adapter.supports(*cap)))
            })
            .collect();
        Err(CapabilityGap {
            backend,
            missing: lacking,
            supported_by,
        })
    }

    /// Registers an adapter under its [`AgentAdapter::id`], returning any replaced adapter.
    pub fn register(&mut self, adapter: Arc<dyn AgentAdapter>) -> Option<Arc<dyn AgentAdapter>> {
        self.adapters.insert(adapter.id(), adapter)
    }

    pub fn unregister(&mut self, id: BackendId) -> Option<Arc<dyn AgentAdapter>> {
        self.adapters.remove(&id)
    }

    pub fn get(&self, id: BackendId) -> Option<Arc<dyn AgentAdapter>> {
        self.adapters.get(&id).cloned()
    }

    pub fn contains(&self, id: BackendId) -> bool {
        self.adapters.contains_key(&id)
    }

    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    /// Returns registered backend IDs in deterministic sorted order.
    pub fn list_ids(&self) -> Vec<BackendId> {
        self.adapters.keys().copied().collect()
    }

    /// Returns all registered adapters belonging to `kind`.
    pub fn adapters_of_kind(&self, kind: BackendKind) -> Vec<Arc<dyn AgentAdapter>> {
        self.adapters
            .iter()
            .filter(|(id, _)| id.kind() == kind)
            .map(|(_, adapter)| Arc::clone(adapter))
            .collect()
    }

    pub fn preference_order(&self) -> &[BackendId] {
        &self.preference_order
    }

    pub fn set_preference_order(&mut self, order: Vec<BackendId>) {
        self.preference_order = order;
    }

    /// Probes every registered adapter in deterministic order to build a discovery snapshot.
    pub async fn detect_all(&self) -> Vec<InstalledBackend> {
        let mut results = Vec::with_capacity(self.adapters.len());
        for adapter in self.adapters.values() {
            results.push(adapter.detect_installed().await);
        }
        results
    }

    /// Resolves a backend synchronously against a caller-supplied discovery snapshot.
    pub fn resolve_with_snapshot(
        &self,
        request: &ResolutionRequest,
        discovered: &[InstalledBackend],
    ) -> Result<ResolutionOutcome, AgentError> {
        let mut skipped = Vec::new();

        if let Some(preferred) = request.preferred {
            match self.evaluate_candidate(preferred, request, discovered) {
                Ok(adapter) => {
                    return Ok(ResolutionOutcome {
                        adapter,
                        backend: preferred,
                        fallback_used: false,
                        skipped,
                    });
                }
                Err(reason) => {
                    if !request.allow_fallback {
                        return Err(strict_error(preferred, reason));
                    }
                    skipped.push(SkippedCandidate {
                        backend: preferred,
                        reason,
                    });
                }
            }
        }

        let mut ordered = Vec::with_capacity(self.adapters.len());
        for &candidate in &self.preference_order {
            if Some(candidate) != request.preferred && self.adapters.contains_key(&candidate) {
                ordered.push(candidate);
            }
        }
        for &candidate in self.adapters.keys() {
            if Some(candidate) != request.preferred && !ordered.contains(&candidate) {
                ordered.push(candidate);
            }
        }

        for candidate in ordered {
            match self.evaluate_candidate(candidate, request, discovered) {
                Ok(adapter) => {
                    return Ok(ResolutionOutcome {
                        adapter,
                        backend: candidate,
                        fallback_used: request.preferred.is_some(),
                        skipped,
                    });
                }
                Err(reason) => skipped.push(SkippedCandidate {
                    backend: candidate,
                    reason,
                }),
            }
        }

        let summary = if skipped.is_empty() {
            "no adapters registered".to_owned()
        } else {
            skipped
                .iter()
                .map(|entry| format!("{} ({:?})", entry.backend, entry.reason))
                .collect::<Vec<_>>()
                .join(", ")
        };
        Err(AgentError::NoMatchingBackend { reason: summary })
    }

    /// Probes registered adapters (when `require_installed` is true) and resolves a backend.
    pub async fn resolve(
        &self,
        request: &ResolutionRequest,
    ) -> Result<ResolutionOutcome, AgentError> {
        let snapshot = if request.require_installed {
            self.detect_all().await
        } else {
            Vec::new()
        };
        self.resolve_with_snapshot(request, &snapshot)
    }

    fn evaluate_candidate(
        &self,
        backend: BackendId,
        request: &ResolutionRequest,
        discovered: &[InstalledBackend],
    ) -> Result<Arc<dyn AgentAdapter>, SkipReason> {
        let Some(adapter) = self.adapters.get(&backend) else {
            return Err(SkipReason::NotRegistered);
        };
        if let Some(kind) = request.preferred_kind
            && adapter.kind() != kind
        {
            return Err(SkipReason::KindMismatch);
        }
        if request.require_installed {
            let status = discovery_status_for(discovered, backend);
            if status != InstallStatus::Available {
                return Err(SkipReason::NotInstalled(status));
            }
        }
        let missing = adapter.capabilities().missing_for(&request.required);
        if !missing.is_empty() {
            return Err(SkipReason::MissingCapabilities(missing));
        }
        Ok(Arc::clone(adapter))
    }
}

fn strict_error(backend: BackendId, reason: SkipReason) -> AgentError {
    match reason {
        SkipReason::NotRegistered => AgentError::NoMatchingBackend {
            reason: format!("requested backend {backend} is not registered"),
        },
        SkipReason::KindMismatch => AgentError::NoMatchingBackend {
            reason: format!("requested backend {backend} does not match required family"),
        },
        SkipReason::NotInstalled(status) => AgentError::NotInstalled {
            backend,
            detail: format!("install status is {status:?}"),
        },
        SkipReason::MissingCapabilities(missing) => AgentError::UnsupportedCapability {
            backend,
            capability: missing.join(", "),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tokio::sync::mpsc;

    use super::*;
    use crate::agent::adapter::{AgentSession, BoxFuture};
    use crate::agent::types::{AgentCapabilities, SessionSpec, TurnInput};

    struct StubAdapter {
        id: BackendId,
        caps: AgentCapabilities,
        installed: InstalledBackend,
    }

    impl StubAdapter {
        fn new(id: BackendId, caps: AgentCapabilities, installed: InstalledBackend) -> Arc<Self> {
            Arc::new(Self {
                id,
                caps,
                installed,
            })
        }
    }

    impl AgentAdapter for StubAdapter {
        fn id(&self) -> BackendId {
            self.id
        }

        fn capabilities(&self) -> AgentCapabilities {
            self.caps.clone()
        }

        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            let report = self.installed.clone();
            Box::pin(async move { report })
        }

        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            let id = self.id;
            let caps = self.caps.clone();
            Box::pin(async move {
                let (_tx, rx) = mpsc::channel(4);
                Ok(AgentSession::new(spec.session_id, id, caps, rx))
            })
        }

        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            _input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }

        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }

        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
    }

    fn sample_registry() -> AdapterRegistry {
        let mut reg = AdapterRegistry::new();
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let pty = BackendId::ProviderCli(ProviderCliKind::GenericPty);
        let anthropic = BackendId::DirectApi(DirectApiProvider::Anthropic);

        reg.register(StubAdapter::new(
            claude,
            AgentCapabilities::provider_cli(ProviderCliKind::ClaudeCode),
            InstalledBackend::missing(claude, "claude binary not on PATH"),
        ));
        reg.register(StubAdapter::new(
            BackendId::Omp,
            AgentCapabilities::omp(),
            InstalledBackend::available(BackendId::Omp, DiscoverySource::UserInstall),
        ));
        reg.register(StubAdapter::new(
            anthropic,
            AgentCapabilities::direct_api(),
            InstalledBackend::available(anthropic, DiscoverySource::EnvironmentCredentials),
        ));
        reg.register(StubAdapter::new(
            pty,
            AgentCapabilities::provider_cli(ProviderCliKind::GenericPty),
            InstalledBackend::available(pty, DiscoverySource::UserInstall),
        ));
        reg
    }

    #[tokio::test]
    async fn falls_back_from_missing_preferred_backend_in_preference_order() {
        let reg = sample_registry();
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let req = ResolutionRequest::for_backend(claude)
            .requiring(CapabilityRequirements::default().with_structured_tool_calls());

        let outcome = reg.resolve(&req).await.unwrap();
        assert_eq!(outcome.backend, BackendId::Omp);
        assert!(outcome.fallback_used);
        assert_eq!(
            outcome.skipped,
            vec![SkippedCandidate {
                backend: claude,
                reason: SkipReason::NotInstalled(InstallStatus::Missing),
            }]
        );
    }

    #[tokio::test]
    async fn strict_mode_returns_typed_error_instead_of_falling_back() {
        let reg = sample_registry();
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let err = reg
            .resolve(&ResolutionRequest::for_backend(claude).strict())
            .await
            .unwrap_err();
        assert_eq!(err.code(), "not_installed");

        let pty = BackendId::ProviderCli(ProviderCliKind::GenericPty);
        let cap_err = reg
            .resolve(
                &ResolutionRequest::for_backend(pty)
                    .requiring(
                        CapabilityRequirements::default()
                            .with_structured_tool_calls()
                            .with_resume(),
                    )
                    .strict(),
            )
            .await
            .unwrap_err();
        assert_eq!(
            cap_err,
            AgentError::UnsupportedCapability {
                backend: pty,
                capability: "structured_tool_calls, resume".to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn filters_by_zero_cli_requirement_and_backend_kind() {
        let reg = sample_registry();
        let req = ResolutionRequest::for_kind(BackendKind::DirectApi)
            .requiring(CapabilityRequirements::default().with_no_external_cli());

        let outcome = reg.resolve(&req).await.unwrap();
        assert_eq!(
            outcome.backend,
            BackendId::DirectApi(DirectApiProvider::Anthropic)
        );
        assert!(!outcome.fallback_used);
        assert_eq!(outcome.adapter.kind(), BackendKind::DirectApi);
    }

    #[test]
    fn user_install_beats_managed_copy_during_discovery_selection() {
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let mut managed = InstalledBackend::available(codex, DiscoverySource::ManagedCopy);
        managed.executable_path = Some(PathBuf::from("/opt/momo/managed/codex"));

        let mut user = InstalledBackend::available(codex, DiscoverySource::UserInstall);
        user.executable_path = Some(PathBuf::from("/usr/local/bin/codex"));

        let entries = [managed, user];
        let picked = select_preferred_install(&entries, codex).unwrap();
        assert_eq!(picked.source, Some(DiscoverySource::UserInstall));
        assert_eq!(
            picked.executable_path,
            Some(PathBuf::from("/usr/local/bin/codex"))
        );
    }

    #[test]
    fn default_backends_register_all_three_families_and_resolve_with_snapshot() {
        let reg = AdapterRegistry::with_default_backends();
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
        let antigravity = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let anthropic = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let openai = BackendId::DirectApi(DirectApiProvider::OpenAi);
        let google = BackendId::DirectApi(DirectApiProvider::Google);
        let openrouter = BackendId::DirectApi(DirectApiProvider::OpenRouter);
        let compat = BackendId::DirectApi(DirectApiProvider::OpenAiCompatible);

        assert_eq!(reg.len(), 9);
        for id in [
            claude,
            codex,
            antigravity,
            BackendId::Omp,
            anthropic,
            openai,
            google,
            openrouter,
            compat,
        ] {
            assert!(reg.contains(id), "missing default backend {id}");
        }

        let snapshot = [
            InstalledBackend::missing(claude, "not installed"),
            InstalledBackend::missing(codex, "not installed"),
            InstalledBackend::missing(BackendId::Omp, "not installed"),
            InstalledBackend::available(anthropic, DiscoverySource::EnvironmentCredentials),
        ];
        let zero_cli_req = ResolutionRequest::default()
            .requiring(CapabilityRequirements::default().with_no_external_cli());
        let outcome = reg.resolve_with_snapshot(&zero_cli_req, &snapshot).unwrap();
        assert_eq!(outcome.backend, anthropic);
        assert_eq!(outcome.adapter.kind(), BackendKind::DirectApi);
    }

    #[tokio::test]
    async fn production_registry_wires_profile_journal_and_preserves_turns_across_hibernate_reload()
    {
        use crate::agent::types::{SessionSpec, TurnInput};

        let profile_dir = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let journal_dir = profile_dir.path().join("agent-journals");
        let anthropic = BackendId::DirectApi(DirectApiProvider::Anthropic);

        // First production registry instance: start, record turns, hibernate.
        let reg1 = AdapterRegistry::with_local_tools_in(&journal_dir);
        let adapter1 = reg1.get(anthropic).expect("anthropic adapter registered");
        let mut session1 = adapter1
            .start(SessionSpec::new("prod-reg-tab-1", ws.path()))
            .await
            .unwrap();
        adapter1
            .steer(
                &session1,
                TurnInput::text("Remember my favorite color is teal."),
            )
            .await
            .unwrap();
        adapter1
            .steer(
                &session1,
                TurnInput::text("Also remember project codename momo."),
            )
            .await
            .unwrap();
        let handle = adapter1.hibernate(&mut session1).await.unwrap();
        assert_eq!(handle.checkpoint_cursor.as_deref(), Some("2"));

        // Second production registry instance (simulating restart) pointing at same profile dir.
        let reg2 = AdapterRegistry::with_local_tools_in(&journal_dir);
        let adapter2 = reg2.get(anthropic).expect("anthropic adapter registered");
        let mut session2 = adapter2
            .resume(
                handle.clone(),
                SessionSpec::new("prod-reg-tab-1", ws.path()),
            )
            .await
            .unwrap();
        let handle2 = adapter2.hibernate(&mut session2).await.unwrap();
        assert_eq!(handle2.checkpoint_cursor.as_deref(), Some("2"));

        // Verify persisted journal on disk holds both conversation turns.
        let store = JournalStore::new(&journal_dir);
        let snapshot = store.load(&handle.native_id).unwrap();
        assert_eq!(snapshot.messages.len(), 2);
        assert_eq!(
            snapshot.messages[0].content,
            "Remember my favorite color is teal."
        );
        assert_eq!(
            snapshot.messages[1].content,
            "Also remember project codename momo."
        );
    }

    #[test]
    fn r16_a_journal_is_read_back_without_starting_its_session() {
        // R16 B2: a restored Direct API tab whose account went away before it started still has its conversation.
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{JournalEntry, JournalHeader};
        use crate::agent::types::ResumeHandle;
        let dir = tempfile::tempdir().unwrap();
        let registry = AdapterRegistry::with_local_tools_in(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let store = JournalStore::new(dir.path());
        store
            .create_if_absent(&JournalHeader::new("saved-1", backend))
            .unwrap();
        for (seq, message) in [
            ConversationMessage::user("Remember codename ORION"),
            ConversationMessage::assistant("Stored ORION."),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .append_entry(
                    "saved-1",
                    &JournalEntry::Message {
                        seq: seq as u64 + 1,
                        timestamp_ms: 1,
                        message,
                    },
                )
                .unwrap();
        }
        let messages = registry.persisted_messages(&ResumeHandle::new(backend, "direct:saved-1"));
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["content"][0]["text"], "Remember codename ORION");
        assert_eq!(messages[1]["role"], "assistant");
        assert!(
            registry
                .persisted_messages(&ResumeHandle::new(backend, "direct:missing"))
                .is_empty()
        );
    }

    #[test]
    fn preflight_names_the_missing_capability_the_backend_and_where_it_runs() {
        use crate::agent::types::{HarnessCapability, RequiredCapabilities};
        let reg = AdapterRegistry::with_default_backends();
        let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
        let managed = RequiredCapabilities::none().with(HarnessCapability::ManagedItems);
        for backend in DEFAULT_PREFERENCE_ORDER.iter().copied() {
            if backend != BackendId::ProviderCli(ProviderCliKind::GenericPty) {
                assert!(reg.preflight(backend, &managed).is_ok(), "{backend:?}");
            }
        }
        let pty = BackendId::ProviderCli(ProviderCliKind::GenericPty);
        let gap = reg.preflight(pty, &managed).unwrap_err();
        assert_eq!(gap.missing, vec![HarnessCapability::ManagedItems]);
        assert!(gap.message().contains("managed_items"));
        assert_eq!(
            preflight(pty, &managed, DEFAULT_PREFERENCE_ORDER.iter().copied()).unwrap_err(),
            gap
        );

        let look = RequiredCapabilities::none().with(HarnessCapability::ReadOnlyLookAround);
        // A Look around runs where the turn's tools can be held to reading: omp, a direct API, Claude Code and Codex
        // (`holds_turn_scope`); Antigravity keeps one ACP session's policy.
        assert!(reg.preflight(claude, &look).is_ok());
        let gap = reg
            .preflight(BackendId::ProviderCli(ProviderCliKind::Antigravity), &look)
            .unwrap_err();
        assert!(gap.supported_by.contains(&BackendId::Omp));
        assert!(gap.supported_by.contains(&claude));
        assert!(
            !gap.supported_by
                .contains(&BackendId::ProviderCli(ProviderCliKind::Antigravity))
        );
    }

    #[test]
    fn live_instruction_updates_reach_every_backend_with_an_instruction_channel() {
        use crate::agent::types::HarnessCapability::LiveInstructionUpdate;
        assert!(BackendId::Omp.supports(LiveInstructionUpdate));
        assert!(BackendId::DirectApi(DirectApiProvider::Anthropic).supports(LiveInstructionUpdate));
        for cli in [
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Codex,
            ProviderCliKind::Antigravity,
        ] {
            assert!(
                BackendId::ProviderCli(cli).supports(LiveInstructionUpdate),
                "{cli}"
            );
        }
        assert!(
            !BackendId::ProviderCli(ProviderCliKind::GenericPty).supports(LiveInstructionUpdate)
        );
        assert!(
            BackendId::ProviderCli(ProviderCliKind::GenericPty)
                .supports(crate::agent::types::HarnessCapability::PtyWorker)
        );
    }

    #[test]
    fn default_profile_journal_dir_is_isolated_under_cfg_test() {
        let dir = default_profile_journal_dir();
        assert!(
            dir.starts_with(std::env::temp_dir()),
            "expected test default journal dir under temp_dir, got {}",
            dir.display()
        );
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let real_mac = PathBuf::from(&home)
                .join("Library")
                .join("Application Support")
                .join("momo")
                .join("agent-journals");
            assert_ne!(dir, real_mac);
        }
    }
}
