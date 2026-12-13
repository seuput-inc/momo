//! Object-safe [`AgentAdapter`] trait and [`AgentSession`] runtime handle.
//!
//! Uses boxed futures ([`BoxFuture`]) rather than `async-trait` so `Cargo.lock` stays unchanged
//! while every adapter remains dyn-compatible (`Arc<dyn AgentAdapter>`).

use crate::relock::Relock;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

static NEXT_SESSION_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

use tokio::sync::mpsc;

use super::types::{
    AgentCapabilities, AgentError, AgentEvent, ApprovalDecision, ApprovalMode, BackendId,
    BackendKind, HarnessCapability, InstalledBackend, ResumeHandle, SessionLifecycleState,
    SessionSpec, TurnInput,
};

/// Object-safe heap-allocated future returned by [`AgentAdapter`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Normalized event receiver owned by an [`AgentSession`].
///
/// Production adapters created with [`AgentSession::new_tagged`] emit `(Option<u64>, AgentEvent)`
/// where `Some(turn_gen)` carries the turn generation captured at dispatch time before spawning
/// the turn. Legacy/test adapters using [`AgentSession::new`] emit untagged `AgentEvent`s.
#[derive(Debug)]
pub struct AgentEventStream {
    inner: AgentEventStreamInner,
}

#[derive(Debug)]
enum AgentEventStreamInner {
    Untagged(mpsc::Receiver<AgentEvent>),
    Tagged(mpsc::Receiver<(Option<u64>, AgentEvent)>),
}

impl AgentEventStream {
    pub fn untagged(rx: mpsc::Receiver<AgentEvent>) -> Self {
        Self {
            inner: AgentEventStreamInner::Untagged(rx),
        }
    }

    pub fn tagged(rx: mpsc::Receiver<(Option<u64>, AgentEvent)>) -> Self {
        Self {
            inner: AgentEventStreamInner::Tagged(rx),
        }
    }

    pub async fn recv(&mut self) -> Option<AgentEvent> {
        self.recv_tagged().await.map(|(_, event)| event)
    }

    pub async fn recv_tagged(&mut self) -> Option<(Option<u64>, AgentEvent)> {
        match &mut self.inner {
            AgentEventStreamInner::Untagged(rx) => rx.recv().await.map(|ev| (None, ev)),
            AgentEventStreamInner::Tagged(rx) => rx.recv().await,
        }
    }

    pub fn try_recv(&mut self) -> Result<AgentEvent, mpsc::error::TryRecvError> {
        self.try_recv_tagged().map(|(_, event)| event)
    }

    pub fn try_recv_tagged(
        &mut self,
    ) -> Result<(Option<u64>, AgentEvent), mpsc::error::TryRecvError> {
        match &mut self.inner {
            AgentEventStreamInner::Untagged(rx) => rx.try_recv().map(|ev| (None, ev)),
            AgentEventStreamInner::Tagged(rx) => rx.try_recv(),
        }
    }
}

/// Runtime handle representing one live or hibernatable session created by an [`AgentAdapter`].
#[derive(Debug)]
pub struct AgentSession {
    /// R9 P1-1: Globally unique monotonic instance ID distinguishing concurrent/replaced adapter
    /// runs that share the same logical `session_id` (tab ID), so stopping an older instance A
    /// NEVER removes a newly attached instance B from the adapter's session map!
    instance_id: u64,
    /// The adapter and its running tasks own this allocation. The lane can wait for their teardown without keeping them alive.
    pub runtime_lifetime: Option<std::sync::Weak<dyn Send + Sync>>,
    session_id: String,
    backend: BackendId,
    capabilities: AgentCapabilities,
    state: SessionLifecycleState,
    pid: Option<u32>,
    resume_handle: Option<ResumeHandle>,
    events: Option<AgentEventStream>,
}

impl AgentSession {
    /// Creates a new session handle attached to an untagged normalized event stream.
    pub fn new(
        session_id: impl Into<String>,
        backend: BackendId,
        capabilities: AgentCapabilities,
        events: mpsc::Receiver<AgentEvent>,
    ) -> Self {
        Self::with_events(
            session_id,
            backend,
            capabilities,
            AgentEventStream::untagged(events),
        )
    }

    /// Creates a new session handle attached to a turn-generation-tagged normalized event stream.
    pub fn new_tagged(
        session_id: impl Into<String>,
        backend: BackendId,
        capabilities: AgentCapabilities,
        events: mpsc::Receiver<(Option<u64>, AgentEvent)>,
    ) -> Self {
        Self::with_events(
            session_id,
            backend,
            capabilities,
            AgentEventStream::tagged(events),
        )
    }

    fn with_events(
        session_id: impl Into<String>,
        backend: BackendId,
        capabilities: AgentCapabilities,
        events: AgentEventStream,
    ) -> Self {
        Self {
            instance_id: NEXT_SESSION_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            runtime_lifetime: None,
            session_id: session_id.into(),
            backend,
            capabilities,
            state: SessionLifecycleState::Ready,
            pid: None,
            resume_handle: None,
            events: Some(events),
        }
    }

    pub fn track_runtime<T: Send + Sync + 'static>(&mut self, runtime: &std::sync::Arc<T>) {
        self.runtime_lifetime =
            Some(std::sync::Arc::downgrade(runtime) as std::sync::Weak<dyn Send + Sync>);
    }

    pub fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub fn with_state(mut self, state: SessionLifecycleState) -> Self {
        self.state = state;
        self
    }

    pub fn with_pid(mut self, pid: u32) -> Self {
        self.pid = Some(pid);
        self
    }

    pub fn with_resume_handle(mut self, handle: ResumeHandle) -> Self {
        self.resume_handle = Some(handle);
        self
    }

    pub fn id(&self) -> &str {
        &self.session_id
    }

    pub fn backend(&self) -> BackendId {
        self.backend
    }

    pub fn kind(&self) -> BackendKind {
        self.backend.kind()
    }

    pub fn capabilities(&self) -> &AgentCapabilities {
        &self.capabilities
    }

    pub fn state(&self) -> SessionLifecycleState {
        self.state
    }

    pub fn set_state(&mut self, state: SessionLifecycleState) {
        self.state = state;
    }

    /// Root child process ID for memory-footprint accounting (`None` for processless `DirectApi`).
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn set_pid(&mut self, pid: Option<u32>) {
        self.pid = pid;
    }

    pub fn resume_handle(&self) -> Option<&ResumeHandle> {
        self.resume_handle.as_ref()
    }

    pub fn set_resume_handle(&mut self, handle: ResumeHandle) {
        self.resume_handle = Some(handle);
    }

    /// The session ended: no process runs for it any more.
    pub fn mark_stopped(&mut self) {
        self.pid = None;
        self.state = SessionLifecycleState::Stopped;
    }

    /// The session sleeps on `handle`, which it hands back.
    pub fn mark_hibernated(&mut self, handle: ResumeHandle) -> ResumeHandle {
        self.pid = None;
        self.state = SessionLifecycleState::Hibernated;
        self.resume_handle = Some(handle.clone());
        handle
    }

    /// Transfers ownership of the normalized event receiver to the lane's pump task.
    pub fn take_events(&mut self) -> Option<AgentEventStream> {
        self.events.take()
    }

    /// Borrows the event receiver directly when driving a session inline.
    pub fn events_mut(&mut self) -> Option<&mut AgentEventStream> {
        self.events.as_mut()
    }
}

/// Uniform lifecycle and discovery contract implemented by every agent backend.
pub trait AgentAdapter: Send + Sync {
    /// Concrete backend identity (family + provider discriminator).
    fn id(&self) -> BackendId;

    /// Coarse backend family (`ProviderCli`, `Omp`, or `DirectApi`).
    fn kind(&self) -> BackendKind {
        self.id().kind()
    }

    /// Static capability profile advertised by this adapter.
    fn capabilities(&self) -> AgentCapabilities;

    /// Whether Momo can hold this adapter's sessions to `capability` ([`HarnessCapability`]), checked before a tab,
    /// a worktree or a prompt is made for a request that needs it (`AdapterRegistry::preflight`).
    fn supports(&self, capability: HarnessCapability) -> bool {
        self.id().supports(capability)
    }

    /// Probes whether this backend is installed, authenticated, or ready on this machine.
    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend>;

    /// Launches a fresh session according to `spec`.
    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>>;

    /// Submits a new user turn to a live session.
    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>>;

    /// Shorten an idle session's provider context. False means no older context was available.
    fn compact(&self, _session: &AgentSession) -> Result<bool, AgentError> {
        Err(AgentError::UnsupportedCapability {
            backend: self.id(),
            capability: "compact".into(),
        })
    }

    /// Injects mid-turn steering input while a turn is already running.
    fn steer<'a>(
        &'a self,
        _session: &'a AgentSession,
        _input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let backend = self.id();
        Box::pin(async move {
            Err(AgentError::UnsupportedCapability {
                backend,
                capability: "mid_turn_steer".to_owned(),
            })
        })
    }

    /// A single-input transport may yield at a safe boundary to continue with
    /// instructions the lane has already retained. Never wait for a later turn.
    fn interrupt_for_steer(&self, _session: &AgentSession, _turn_gen: u64) -> bool {
        false
    }

    /// Requests cooperative interruption of the currently running turn.
    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>>;

    /// Whether this adapter's [`AgentEvent::ApprovalRequested`] holds its action until
    /// [`AgentAdapter::respond_approval`] answers it. The lane then shows the approval card and
    /// sends the person's answer back; for an adapter that answers `false` the event only reports
    /// what the backend already decided, and the lane shows it as a notice.
    fn answers_approvals(&self) -> bool {
        false
    }

    /// Whether the pending request `request_id` of session `session_id` offers approval for the
    /// rest of the session. The lane shows that choice only when it is offered, so a person is
    /// never promised a duration the backend does not keep.
    fn offers_session_approval(&self, _session_id: &str, _request_id: &str) -> bool {
        true
    }

    /// How session `session_id`'s running turn stands, for the lane's stall watchdog (`sidecar/agent_lane/stall.rs`):
    /// whether what would end the turn (its process, its reader) still runs, and how long it has been silent. `None`
    /// when the backend cannot tell; the lane then goes by the events it received.
    fn turn_liveness(&self, _session_id: &str) -> Option<TurnLiveness> {
        None
    }

    /// Delivers the person's decision for a pending [`AgentEvent::ApprovalRequested`] under its
    /// original `request_id`. An id the backend no longer waits on (answered, resolved by the
    /// backend, or its turn ended) is not an error. A decision that cannot be delivered must leave
    /// the action unrun; an adapter never runs an approval-gated action without this call.
    fn respond_approval<'a>(
        &'a self,
        _session: &'a AgentSession,
        _request_id: &'a str,
        _decision: ApprovalDecision,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let backend = self.id();
        Box::pin(async move {
            Err(AgentError::UnsupportedCapability {
                backend,
                capability: "tool_approvals".to_owned(),
            })
        })
    }

    /// Applies a runtime [`ApprovalMode`] change to an already-started session.
    ///
    /// Backends MUST implement this (updating live policy or rebinding on the next turn) rather
    /// than silently returning `Ok(())` while keeping a stale approval policy.
    fn set_approval_mode<'a>(
        &'a self,
        _session: &'a AgentSession,
        _mode: ApprovalMode,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        let backend = self.id();
        Box::pin(async move {
            Err(AgentError::UnsupportedCapability {
                backend,
                capability: "set_approval_mode".to_owned(),
            })
        })
    }

    /// Applies both [`ApprovalMode`] and whether session-scoped approval grants (`always-ask-cached`
    /// vs `always-ask`) are permitted on an already-started session.
    fn set_approval_policy<'a>(
        &'a self,
        session: &'a AgentSession,
        mode: ApprovalMode,
        _allow_session_grants: bool,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        self.set_approval_mode(session, mode)
    }

    /// Flushes session state, persists an opaque [`ResumeHandle`], and releases runtime resources.
    fn hibernate<'a>(
        &'a self,
        _session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        let backend = self.id();
        Box::pin(async move {
            Err(AgentError::UnsupportedCapability {
                backend,
                capability: "idle_hibernation".to_owned(),
            })
        })
    }

    /// Rehydrates a previously persisted or hibernated session from its [`ResumeHandle`].
    fn resume(
        &self,
        handle: ResumeHandle,
        _spec: SessionSpec,
    ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        let expected = self.id();
        Box::pin(async move {
            if handle.backend != expected {
                return Err(AgentError::InvalidResumeHandle {
                    expected,
                    found: handle.backend,
                });
            }
            Err(AgentError::UnsupportedCapability {
                backend: expected,
                capability: "resume".to_owned(),
            })
        })
    }

    /// Commit the A2UI events the lane supplied from MCP when the CLI omitted the tool input.
    /// The lane publishes these same events only after the journal accepts them.
    fn record_a2ui(
        &self,
        _session: &AgentSession,
        _turn_gen: u64,
        _events: &[AgentEvent],
    ) -> Result<(), AgentError> {
        Err(AgentError::UnsupportedCapability {
            backend: self.id(),
            capability: "a2ui transcript repair".into(),
        })
    }

    /// Returns persisted/in-memory conversation messages in OMP transcript format for chat
    /// hydration and `get_transcript_page` readback after resume or restart.
    fn session_messages<'a>(
        &'a self,
        _session: &'a AgentSession,
    ) -> BoxFuture<'a, Vec<serde_json::Value>> {
        Box::pin(async { Vec::new() })
    }

    /// Stops the session and tears down any child process or active network stream.
    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>>;
}

/// [`AgentAdapter::resume`] for a backend that resumes by starting `spec` on `handle`, once `handle` is its own.
pub fn resume_by_start<A: AgentAdapter + ?Sized>(
    adapter: &A,
    handle: ResumeHandle,
    mut spec: SessionSpec,
) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
    let expected = adapter.id();
    if handle.backend != expected {
        return Box::pin(async move {
            Err(AgentError::InvalidResumeHandle {
                expected,
                found: handle.backend,
            })
        });
    }
    spec.resume = Some(handle);
    adapter.start(spec)
}

/// What a backend knows of its running turn ([`AgentAdapter::turn_liveness`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TurnLiveness {
    /// What ends the turn (its CLI process, the task reading it) still runs. `false`: it ended and the turn's end
    /// may never come.
    pub alive: bool,
    /// Milliseconds since the backend last read anything of the turn (a stream line, tool output).
    pub quiet_ms: u64,
    /// A tool or a background task runs, so a long silence can be its work.
    pub working: bool,
}

/// A backend's record of its running turn's last sign of life, read into [`TurnLiveness`].
#[derive(Debug)]
pub struct LivenessClock {
    last: StdMutex<Instant>,
    working: AtomicBool,
}

impl Default for LivenessClock {
    fn default() -> Self {
        Self {
            last: StdMutex::new(Instant::now()),
            working: AtomicBool::new(false),
        }
    }
}

impl LivenessClock {
    /// The turn showed a sign of life now.
    pub fn touch(&self) {
        *self.last.relock() = Instant::now();
    }

    /// Whether a tool or background task runs now.
    pub fn set_working(&self, working: bool) {
        self.working.store(working, Ordering::Relaxed);
    }

    /// A new turn starts: silent since now, nothing running yet.
    pub fn restart(&self) {
        self.touch();
        self.set_working(false);
    }

    pub fn snapshot(&self, alive: bool) -> TurnLiveness {
        let last = *self.last.relock();
        TurnLiveness {
            alive,
            quiet_ms: u64::try_from(last.elapsed().as_millis()).unwrap_or(u64::MAX),
            working: self.working.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
pub(super) mod testing {
    use super::*;
    use std::sync::Arc;

    pub struct StubAdapter {
        id: BackendId,
        caps: AgentCapabilities,
        installed: InstalledBackend,
    }

    impl StubAdapter {
        pub fn new(
            id: BackendId,
            caps: AgentCapabilities,
            installed: InstalledBackend,
        ) -> Arc<Self> {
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
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::agent::types::{DiscoverySource, ProviderCliKind, TurnFinishReason};

    struct MinimalPtyAdapter;

    impl AgentAdapter for MinimalPtyAdapter {
        fn id(&self) -> BackendId {
            BackendId::ProviderCli(ProviderCliKind::GenericPty)
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::provider_cli(ProviderCliKind::GenericPty)
        }

        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async { InstalledBackend::available(self.id(), DiscoverySource::UserInstall) })
        }

        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                let (tx, rx) = mpsc::channel(8);
                let _ = tx
                    .send(AgentEvent::state(SessionLifecycleState::Ready))
                    .await;
                Ok(AgentSession::new(
                    spec.session_id,
                    self.id(),
                    self.capabilities(),
                    rx,
                ))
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
            session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                session.set_state(SessionLifecycleState::Stopped);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn adapter_trait_is_dyn_compatible_and_defaults_guard_optional_operations() {
        let adapter: Arc<dyn AgentAdapter> = Arc::new(MinimalPtyAdapter);
        assert_eq!(adapter.kind(), BackendKind::ProviderCli);

        let mut session = adapter
            .start(SessionSpec::new("tab-1", "/tmp"))
            .await
            .unwrap();
        assert_eq!(session.id(), "tab-1");
        assert_eq!(session.kind(), BackendKind::ProviderCli);
        assert_eq!(session.state(), SessionLifecycleState::Ready);

        let mut rx = session.take_events().unwrap();
        assert!(session.take_events().is_none());
        assert_eq!(
            rx.recv().await,
            Some(AgentEvent::state(SessionLifecycleState::Ready))
        );

        let steer_err = adapter
            .steer(&session, TurnInput::text("hurry"))
            .await
            .unwrap_err();
        assert_eq!(
            steer_err,
            AgentError::UnsupportedCapability {
                backend: BackendId::ProviderCli(ProviderCliKind::GenericPty),
                capability: "mid_turn_steer".to_owned(),
            }
        );

        let hibernate_err = adapter.hibernate(&mut session).await.unwrap_err();
        assert_eq!(hibernate_err.code(), "unsupported_capability");

        let mismatch_err = adapter
            .resume(
                ResumeHandle::new(BackendId::Omp, "/tmp/session.jsonl"),
                SessionSpec::new("tab-1", "/tmp"),
            )
            .await
            .unwrap_err();
        assert_eq!(
            mismatch_err,
            AgentError::InvalidResumeHandle {
                expected: BackendId::ProviderCli(ProviderCliKind::GenericPty),
                found: BackendId::Omp,
            }
        );

        let unsupported_resume = adapter
            .resume(
                ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::GenericPty), "pty-1"),
                SessionSpec::new("tab-1", "/tmp"),
            )
            .await
            .unwrap_err();
        assert_eq!(unsupported_resume.code(), "unsupported_capability");

        adapter.stop(&mut session).await.unwrap();
        assert_eq!(session.state(), SessionLifecycleState::Stopped);

        let finish = AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        };
        assert!(matches!(finish, AgentEvent::TurnFinished { .. }));
    }
}
