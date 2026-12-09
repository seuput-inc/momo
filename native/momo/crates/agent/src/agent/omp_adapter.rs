//! Concrete [`AgentAdapter`] for stock `omp` (`omp --mode rpc-ui`), making OMP an optional
//! first-class adapter alongside Provider CLI and Direct LLM API backends.
//!
//! Spawns `omp --mode rpc-ui` over `tokio::process` pipes, translates outbound NDJSON frames
//! through [`crate::agent::omp_contract::translate_omp_raw_line`] into normalized [`AgentEvent`]s,
//! preserves durable session paths in [`ResumeHandle`], and gracefully flushes stdin on
//! `hibernate` / `stop` so stock `omp` emits `session_shutdown`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};

use serde_json::json;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

use super::adapter::{AgentAdapter, AgentSession, BoxFuture};
use super::backends::detect::{
    CliCommandSpec, DiscoveryEnv, build_tokio_command, detect_cli, detect_cli_in,
    resolve_effective_cli_env, spawn_managed_child,
};
use super::omp_contract::{OmpContractState, OmpFrameTranslation, translate_omp_raw_line};
use super::types::{
    AgentCapabilities, AgentError, AgentEvent, BackendId, DiscoverySource, InstalledBackend,
    ResumeHandle, SessionLifecycleState, SessionSpec, TurnInput,
};

const EVENT_CHANNEL_CAPACITY: usize = 256;
/// How long `stop` waits for the omp it ended to be gone. On Windows a process still running in a folder keeps that
/// folder from being removed, so a throwaway session's scratch folder goes only after its omp did.
const STOP_EXIT_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Builds the exact `omp --mode rpc-ui` invocation spec for a fresh or resumed session.
pub fn build_omp_command(
    binary: PathBuf,
    spec: &SessionSpec,
    resume_path: Option<&str>,
    bridge_entry: Option<&PathBuf>,
    is_windows: bool,
) -> CliCommandSpec {
    let mut args = vec!["--mode".to_owned(), "rpc-ui".to_owned()];

    // A one-off session (`SessionSpec::ephemeral`: automatic titles, prompt suggestions) saves no session file; one
    // whose model may use no tool (`SessionSpec::disable_tools`) gets stock's `--no-tools` (no built-in tool, MCP,
    // extension, custom tool or memory) and no extension, skill, rule or LSP, and loads no bridge (stock refuses `-e`
    // beside `--no-tools`).
    if spec.ephemeral {
        args.push("--no-session".to_owned());
    }
    if spec.disable_tools {
        args.extend(
            [
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-rules",
                "--no-lsp",
            ]
            .map(str::to_owned),
        );
    }

    if let Some(entry) = bridge_entry.filter(|_| !spec.disable_tools) {
        args.push("-e".to_owned());
        args.push(entry.to_string_lossy().into_owned());
    }

    let effective_session = resume_path
        .filter(|path| !path.is_empty())
        .or_else(|| spec.resume.as_ref().map(|handle| handle.native_id.as_str()))
        .filter(|path| !path.is_empty());
    if let Some(session_path) = effective_session {
        args.push("--session".to_owned());
        args.push(session_path.to_owned());
    }

    if let Some(model) = spec.model.as_deref().filter(|model| !model.is_empty()) {
        args.push("--model".to_owned());
        args.push(model.to_owned());
    }

    if let Some(level) = spec.effort.as_deref().filter(|level| !level.is_empty()) {
        args.push("--thinking".to_owned());
        args.push(level.to_owned());
    }

    // Stock omp's own launch flag (`--service-tier`, its OpenAI-family tier); a live tab changes speed through
    // stock `set_fast_mode` and the bridge's `composer.set_ultrafast` instead.
    if let Some(tier) = spec.speed.openai_service_tier() {
        args.push("--service-tier".to_owned());
        args.push(tier.to_owned());
    }

    args.extend(spec.extra_args.iter().cloned());
    CliCommandSpec::new(binary, args, is_windows)
}

/// Pumps NDJSON stdout lines from stock `omp --mode rpc-ui` through [`translate_omp_raw_line`]
/// into normalized [`AgentEvent`]s, returning the observed [`ResumeHandle`].
pub async fn pump_omp_stream<R: AsyncBufRead + Unpin>(
    mut reader: R,
    state: &mut OmpContractState,
    tx: &mpsc::Sender<AgentEvent>,
) -> Result<Option<ResumeHandle>, AgentError> {
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        match translate_omp_raw_line(line.as_bytes(), state) {
            Ok(OmpFrameTranslation::Events(events)) => {
                for event in events {
                    if tx.send(event).await.is_err() {
                        return Ok(state.resume_handle());
                    }
                }
            }
            Ok(OmpFrameTranslation::Passthrough(_) | OmpFrameTranslation::Ignored) => {}
            Err(error) => {
                let _ = tx
                    .send(AgentEvent::Error {
                        code: error.code().to_owned(),
                        message: error.to_string(),
                        retryable: false,
                    })
                    .await;
            }
        }
    }
    Ok(state.resume_handle())
}

struct OmpSessionState {
    stdin_tx: Option<mpsc::Sender<Vec<u8>>>,
    kill_tx: Option<oneshot::Sender<()>>,
    resume_handle: Arc<StdMutex<Option<ResumeHandle>>>,
    cwd: PathBuf,
    /// True once the omp and its process tree are gone.
    exited: watch::Receiver<bool>,
}

/// Concrete [`AgentAdapter`] wrapping stock `omp` as an optional execution backend.
pub struct OmpAdapter {
    binary_override: Option<PathBuf>,
    bridge_entry: Option<PathBuf>,
    discovery_env: Option<DiscoveryEnv>,
    sessions: Arc<StdMutex<HashMap<String, OmpSessionState>>>,
}

impl Default for OmpAdapter {
    fn default() -> Self {
        Self::new()
    }
}

fn omp_input(command: &str, input: &TurnInput) -> Result<serde_json::Value, AgentError> {
    crate::agent::attachments::validate(BackendId::Omp, &input.attachments)?;
    let mut payload = json!({"type":command,"message":input.prompt});
    if !input.attachments.is_empty() {
        payload["images"] = input
            .attachments
            .iter()
            .map(crate::agent::attachments::image_block)
            .collect();
    }
    Ok(payload)
}

impl OmpAdapter {
    pub fn new() -> Self {
        Self {
            binary_override: None,
            bridge_entry: None,
            discovery_env: None,
            sessions: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    pub fn with_binary(mut self, binary: PathBuf) -> Self {
        self.binary_override = Some(binary);
        self
    }

    pub fn with_bridge_entry(mut self, entry: PathBuf) -> Self {
        self.bridge_entry = Some(entry);
        self
    }

    pub fn with_discovery_env(mut self, env: DiscoveryEnv) -> Self {
        self.discovery_env = Some(env);
        self
    }

    fn resolve_binary(&self) -> Result<(PathBuf, bool), AgentError> {
        let is_windows = self
            .discovery_env
            .as_ref()
            .map_or(cfg!(windows), |env| env.is_windows);

        if let Some(path) = &self.binary_override {
            return Ok((path.clone(), is_windows));
        }

        if let Ok(override_path) = std::env::var("MOMO_OMP") {
            let trimmed = override_path.trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed);
                if candidate.is_file() {
                    return Ok((candidate, is_windows));
                }
            }
        }

        let info = match &self.discovery_env {
            Some(env) => detect_cli_in(BackendId::Omp, env),
            None => detect_cli(BackendId::Omp),
        };
        if let Some(path) = info.binary_path {
            Ok((path, is_windows))
        } else {
            Err(AgentError::NotInstalled {
                backend: BackendId::Omp,
                detail: info
                    .detail
                    .unwrap_or_else(|| "stock `omp` binary was not found on PATH".to_owned()),
            })
        }
    }

    fn send_json_line(&self, session_id: &str, line: Vec<u8>) -> Result<(), AgentError> {
        let stdin_tx = {
            let guard = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard
                .get(session_id)
                .and_then(|state| state.stdin_tx.clone())
        };
        let Some(tx) = stdin_tx else {
            return Err(AgentError::SessionNotReady {
                state: SessionLifecycleState::Stopped,
            });
        };
        tx.try_send(line).map_err(|_| AgentError::Transport {
            message: "OMP stdin channel is closed or full".to_owned(),
        })
    }

    async fn launch_session(
        &self,
        spec: SessionSpec,
        resume_handle: Option<ResumeHandle>,
    ) -> Result<AgentSession, AgentError> {
        let (binary, is_windows) = self.resolve_binary()?;
        let resume_path = resume_handle
            .as_ref()
            .map(|h| h.native_id.as_str())
            .or_else(|| spec.resume.as_ref().map(|h| h.native_id.as_str()));
        let mut cmd_spec = build_omp_command(
            binary,
            &spec,
            resume_path,
            self.bridge_entry.as_ref(),
            is_windows,
        );

        let mut effective_env = resolve_effective_cli_env(BackendId::Omp, &spec)?;
        // A host account may have a custom ambient OMP_AGENT_DIR. Only a registered,
        // isolated profile can authorize reading these files.
        let policy = if let Some(id) = &spec.account_id
            && effective_env.contains_key("OMP_AGENT_DIR")
        {
            let registered = crate::accounts::resolve_session_isolation(id)
                .map_err(|message| AgentError::InvalidSpec { message })?;
            if let Some(dir) = registered.isolated_env.get("OMP_AGENT_DIR") {
                let policy = crate::accounts::omp_policy::apply(
                    &mut cmd_spec,
                    &spec.cwd,
                    &effective_env,
                    std::path::Path::new(dir),
                )
                .await
                .map_err(|message| AgentError::InvalidSpec { message })?;
                // The account may have been removed or disabled while stock read its settings.
                effective_env = resolve_effective_cli_env(BackendId::Omp, &spec)?;
                policy
            } else {
                None
            }
        } else {
            None
        };
        let mut command = build_tokio_command(&cmd_spec, Some(&spec.cwd), &effective_env, &[]);
        let (mut child, mut tree) = spawn_managed_child(&mut command, "omp")?;
        let pid = child.id();

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(64);
        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        let (event_tx, event_rx) = mpsc::channel::<AgentEvent>(EVENT_CHANNEL_CAPACITY);

        let initial_handle = resume_handle.or_else(|| spec.resume.clone());
        let shared_handle = Arc::new(StdMutex::new(initial_handle.clone()));

        if let Some(mut child_stdin) = stdin {
            tokio::spawn(async move {
                while let Some(mut line) = stdin_rx.recv().await {
                    if !line.ends_with(b"\n") {
                        line.push(b'\n');
                    }
                    if child_stdin.write_all(&line).await.is_err() {
                        break;
                    }
                    let _ = child_stdin.flush().await;
                }
                let _ = child_stdin.shutdown().await;
            });
        }

        let handle_slot = Arc::clone(&shared_handle);
        let initial_path = initial_handle.as_ref().map(|h| PathBuf::from(&h.native_id));
        let event_tx_clone = event_tx.clone();
        tokio::spawn(async move {
            let mut contract_state = OmpContractState::new();
            if let Some(path) = initial_path {
                contract_state.set_session_path(path);
            }
            if let Some(child_stdout) = stdout {
                let reader = BufReader::new(child_stdout);
                if let Ok(Some(handle)) =
                    pump_omp_stream(reader, &mut contract_state, &event_tx_clone).await
                {
                    *handle_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handle);
                }
            }
        });

        let sessions_ref = Arc::clone(&self.sessions);
        let session_id_for_wait = spec.session_id.clone();
        let (exited_tx, exited) = watch::channel(false);
        tokio::spawn(async move {
            let _policy = policy;
            tokio::select! {
                _ = child.wait() => tree.mark_reaped(),
                _ = &mut kill_rx => {
                    tree.terminate_and_wait(&mut child).await;
                }
            }
            exited_tx.send_replace(true);
            let _ = event_tx
                .send(AgentEvent::SessionStateChanged {
                    state: SessionLifecycleState::Stopped,
                    detail: None,
                })
                .await;
            if let Ok(mut guard) = sessions_ref.lock()
                && let Some(entry) = guard.get_mut(&session_id_for_wait)
            {
                entry.stdin_tx = None;
                entry.kill_tx = None;
            }
        });

        let session_state = OmpSessionState {
            stdin_tx: Some(stdin_tx),
            kill_tx: Some(kill_tx),
            resume_handle: shared_handle,
            cwd: spec.cwd.clone(),
            exited,
        };
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(spec.session_id.clone(), session_state);

        let mut session = AgentSession::new(
            spec.session_id,
            BackendId::Omp,
            self.capabilities(),
            event_rx,
        );
        if let Some(pid) = pid {
            session = session.with_pid(pid);
        }
        if let Some(handle) = initial_handle {
            session = session.with_resume_handle(handle);
        }
        Ok(session)
    }
}

impl AgentAdapter for OmpAdapter {
    fn id(&self) -> BackendId {
        BackendId::Omp
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities::omp()
    }

    fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
        Box::pin(async {
            if let Some(path) = &self.binary_override {
                if path.is_file() {
                    let mut info =
                        InstalledBackend::available(BackendId::Omp, DiscoverySource::UserInstall);
                    info.executable_path = Some(path.clone());
                    return info;
                }
                return InstalledBackend::missing(
                    BackendId::Omp,
                    format!("configured OMP binary does not exist: {}", path.display()),
                );
            }
            if let Ok(override_path) = std::env::var("MOMO_OMP") {
                let trimmed = override_path.trim();
                if !trimmed.is_empty() {
                    let path = PathBuf::from(trimmed);
                    if path.is_file() {
                        let mut info = InstalledBackend::available(
                            BackendId::Omp,
                            DiscoverySource::UserInstall,
                        );
                        info.executable_path = Some(path);
                        return info;
                    }
                }
            }
            let info = match &self.discovery_env {
                Some(env) => detect_cli_in(BackendId::Omp, env),
                None => detect_cli(BackendId::Omp),
            };
            info.to_installed_backend()
        })
    }

    fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        Box::pin(async move { self.launch_session(spec, None).await })
    }

    fn send_turn<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let payload = omp_input("prompt", &input)?;
            self.send_json_line(session.id(), payload.to_string().into_bytes())
        })
    }

    fn steer<'a>(
        &'a self,
        session: &'a AgentSession,
        input: TurnInput,
    ) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let payload = omp_input("steer", &input)?;
            self.send_json_line(session.id(), payload.to_string().into_bytes())
        })
    }

    fn interrupt<'a>(&'a self, session: &'a AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let payload = json!({ "type": "abort" });
            self.send_json_line(session.id(), payload.to_string().into_bytes())
        })
    }

    fn hibernate<'a>(
        &'a self,
        session: &'a mut AgentSession,
    ) -> BoxFuture<'a, Result<ResumeHandle, AgentError>> {
        Box::pin(async move {
            let removed = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(session.id());

            let handle = if let Some(mut state) = removed {
                // Dropping stdin first gives OMP a chance to flush session_shutdown cleanly.
                state.stdin_tx.take();
                if let Some(kill_tx) = state.kill_tx.take() {
                    let _ = kill_tx.send(());
                }
                let observed = state
                    .resume_handle
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                observed
                    .or_else(|| session.resume_handle().cloned())
                    .unwrap_or_else(|| {
                        let mut handle = ResumeHandle::new(BackendId::Omp, session.id());
                        handle.cwd = Some(state.cwd.clone());
                        handle
                    })
            } else {
                session
                    .resume_handle()
                    .cloned()
                    .unwrap_or_else(|| ResumeHandle::new(BackendId::Omp, session.id()))
            };

            session.set_pid(None);
            session.set_state(SessionLifecycleState::Hibernated);
            session.set_resume_handle(handle.clone());
            Ok(handle)
        })
    }

    fn resume(
        &self,
        handle: ResumeHandle,
        spec: SessionSpec,
    ) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
        Box::pin(async move {
            if handle.backend != BackendId::Omp {
                return Err(AgentError::InvalidResumeHandle {
                    expected: BackendId::Omp,
                    found: handle.backend,
                });
            }
            self.launch_session(spec, Some(handle)).await
        })
    }

    fn stop<'a>(&'a self, session: &'a mut AgentSession) -> BoxFuture<'a, Result<(), AgentError>> {
        Box::pin(async move {
            let removed = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(session.id());
            if let Some(mut state) = removed {
                state.stdin_tx.take();
                if let Some(kill_tx) = state.kill_tx.take() {
                    let _ = kill_tx.send(());
                }
                // Returns once the omp is gone (bounded), so the caller may remove the folder it ran in.
                let _ =
                    tokio::time::timeout(STOP_EXIT_WAIT, state.exited.wait_for(|gone| *gone)).await;
            }
            session.set_pid(None);
            session.set_state(SessionLifecycleState::Stopped);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{InstallStatus, ProviderCliKind, TurnFinishReason};

    #[test]
    fn prompt_and_steer_forward_image_only_turns() {
        let mut input = TurnInput::text("");
        input.attachments = crate::agent::attachments::pictures();
        for cmd in ["prompt", "steer"] {
            let frame = omp_input(cmd, &input).unwrap();
            assert_eq!(frame["message"], "");
            assert_eq!(
                frame["images"],
                json!([{"type":"image","mimeType":"image/png","data":"AQ=="},{"type":"image","mimeType":"image/png","data":"Ag=="}])
            );
        }
    }
    #[test]
    fn builds_omp_rpc_ui_command_with_bridge_model_and_resume_session() {
        let mut spec = SessionSpec::new("tab-omp-1", PathBuf::from("/workspace"));
        spec.model = Some("anthropic/claude-sonnet-4".to_owned());
        spec.extra_args = vec!["--no-title".to_owned()];

        let bridge = PathBuf::from("/app/resources/gui-bridge/index.ts");
        let cmd = build_omp_command(
            PathBuf::from("/usr/local/bin/omp"),
            &spec,
            Some("/sessions/s1.jsonl"),
            Some(&bridge),
            false,
        );

        assert_eq!(cmd.program, PathBuf::from("/usr/local/bin/omp"));
        assert!(!cmd.use_cmd_shim);
        assert_eq!(
            cmd.args,
            vec![
                "--mode",
                "rpc-ui",
                "-e",
                "/app/resources/gui-bridge/index.ts",
                "--session",
                "/sessions/s1.jsonl",
                "--model",
                "anthropic/claude-sonnet-4",
                "--no-title",
            ]
        );
    }

    /// An automatic title asked of an OMP `fastHelper`: stock keeps no session file, offers no tool, extension, skill
    /// or LSP, and no bridge loads.
    #[test]
    fn a_throwaway_session_saves_nothing_and_loads_no_tools_or_bridge() {
        let mut spec = SessionSpec::new("momo-title-1", PathBuf::from("/tmp/momo-title-x"));
        spec.model = Some("anthropic/claude-haiku-4-5".to_owned());
        spec.ephemeral = true;
        spec.disable_tools = true;
        let bridge = PathBuf::from("/app/resources/gui-bridge/index.ts");
        assert_eq!(
            build_omp_command(PathBuf::from("omp"), &spec, None, Some(&bridge), false).args,
            [
                "--mode",
                "rpc-ui",
                "--no-session",
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-rules",
                "--no-lsp",
                "--model",
                "anthropic/claude-haiku-4-5",
            ]
        );
    }

    /// `stop` returns only after the omp is gone, so a throwaway title session's scratch folder (its working folder)
    /// can be removed at once; on Windows a process still running there would keep it (a sharing violation).
    #[tokio::test]
    async fn stop_waits_for_the_omp_to_exit_before_returning() {
        let bin = tempfile::tempdir().unwrap();
        #[cfg(windows)]
        let fake = {
            let path = bin.path().join("fake-omp.cmd");
            std::fs::write(&path, "@echo off\r\nping -n 60 127.0.0.1 >nul\r\n").unwrap();
            path
        };
        #[cfg(not(windows))]
        let fake = {
            use std::os::unix::fs::PermissionsExt;
            let path = bin.path().join("fake-omp.sh");
            std::fs::write(&path, "#!/bin/sh\nsleep 60\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let scratch = tempfile::tempdir().unwrap();
        let cwd = scratch.path().join("momo-title-run");
        std::fs::create_dir(&cwd).unwrap();
        let adapter = OmpAdapter::new().with_binary(fake);
        let mut spec = SessionSpec::new("momo-title-7", &cwd);
        spec.ephemeral = true;
        let mut session = adapter.start(spec).await.unwrap();
        let pid = session.pid().expect("the fake omp runs");
        adapter.stop(&mut session).await.unwrap();
        #[cfg(unix)]
        assert!(
            !crate::sys::alive(pid),
            "the omp was reaped before stop returned"
        );
        #[cfg(windows)]
        let _ = pid;
        std::fs::remove_dir(&cwd).expect("nothing runs in the folder any more");
    }

    /// The prompt suggestion on an OMP fast helper: no session file, stock's `--no-tools` (and no extension, which stock
    /// refuses beside it, even when the adapter has a bridge), no skills or rules, the role's effort as `--thinking`.
    #[test]
    fn a_one_off_session_without_tools_saves_nothing_and_loads_nothing() {
        let bridge = PathBuf::from("/app/resources/gui-bridge/index.ts");
        let mut spec = SessionSpec::new("momo-suggest", PathBuf::from("/tmp/momo-suggest-1"));
        spec.model = Some("anthropic/claude-haiku-4-5".to_owned());
        let normal =
            build_omp_command(PathBuf::from("omp"), &spec, None, Some(&bridge), false).args;
        for flag in ["--no-session", "--no-tools", "--thinking"] {
            assert!(!normal.iter().any(|arg| arg == flag), "{flag}: {normal:?}");
        }
        assert!(normal.iter().any(|arg| arg == "-e"));
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec.effort = Some("low".to_owned());
        let args = build_omp_command(PathBuf::from("omp"), &spec, None, Some(&bridge), false).args;
        for flag in ["--no-session", "--no-tools", "--no-skills", "--no-rules"] {
            assert!(args.iter().any(|arg| arg == flag), "{flag}: {args:?}");
        }
        assert!(!args.iter().any(|arg| arg == "-e"), "{args:?}");
        let at = args.iter().position(|arg| arg == "--thinking").unwrap();
        assert_eq!(args[at + 1], "low");
    }

    #[test]
    fn speed_rides_stock_omps_own_service_tier_flag() {
        use crate::agent::speed::SpeedMode;
        let argv = |speed| {
            let mut spec = SessionSpec::new("tab-omp-1", PathBuf::from("/workspace"));
            spec.model = Some("openai/gpt-5.4".to_owned());
            spec.speed = speed;
            build_omp_command(PathBuf::from("omp"), &spec, None, None, false).args
        };
        let tier = |args: Vec<String>| {
            args.iter()
                .position(|arg| arg == "--service-tier")
                .map(|at| args[at + 1].clone())
        };
        assert_eq!(tier(argv(SpeedMode::Fast)).as_deref(), Some("priority"));
        assert_eq!(
            tier(argv(SpeedMode::Ultrafast)).as_deref(),
            Some("ultrafast")
        );
        assert_eq!(tier(argv(SpeedMode::Standard)), None);
    }

    #[tokio::test]
    async fn pumps_mock_omp_ndjson_stream_into_normalized_agent_events_and_resume_handle() {
        let stream = concat!(
            r#"{"type":"agent_start","sessionId":"omp-sess-77"}"#,
            "\n",
            r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hello from OMP"}}"#,
            "\n",
            r#"{"type":"agent_end"}"#,
            "\n"
        );
        let (tx, mut rx) = mpsc::channel(16);
        let mut state = OmpContractState::new();
        state.set_session_path("/tmp/omp-sess-77.jsonl");

        let handle = pump_omp_stream(stream.as_bytes(), &mut state, &tx)
            .await
            .expect("pump succeeds")
            .expect("resume handle produced");
        assert_eq!(handle.backend, BackendId::Omp);
        assert_eq!(handle.native_id, "/tmp/omp-sess-77.jsonl");

        let mut received = Vec::new();
        while let Ok(event) = rx.try_recv() {
            received.push(event);
        }
        assert!(matches!(received[0], AgentEvent::TurnStarted { .. }));
        assert!(matches!(
            &received[1],
            AgentEvent::TextDelta { text, .. } if text == "Hello from OMP"
        ));
        assert!(matches!(
            received[2],
            AgentEvent::TurnFinished {
                reason: TurnFinishReason::Completed,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn hibernate_and_resume_preserve_omp_handle_and_reject_wrong_backend() {
        let adapter = OmpAdapter::new().with_discovery_env(DiscoveryEnv {
            path_dirs: Vec::new(),
            extra_dirs: Vec::new(),
            managed_dirs: Vec::new(),
            managed_first: Vec::new(),
            pathext: vec![".exe".to_owned()],
            is_windows: false,
        });

        let installed = adapter.detect_installed().await;
        assert_eq!(installed.backend, BackendId::Omp);
        assert_eq!(installed.status, InstallStatus::Missing);

        let (_tx, rx) = mpsc::channel(4);
        let mut session = AgentSession::new("tab-1", BackendId::Omp, adapter.capabilities(), rx)
            .with_pid(4242)
            .with_resume_handle(ResumeHandle::new(BackendId::Omp, "/sessions/abc.jsonl"));

        let handle = adapter
            .hibernate(&mut session)
            .await
            .expect("hibernate succeeds");
        assert_eq!(handle.backend, BackendId::Omp);
        assert_eq!(handle.native_id, "/sessions/abc.jsonl");
        assert_eq!(session.pid(), None);
        assert_eq!(session.state(), SessionLifecycleState::Hibernated);

        // Wrong backend handle is rejected before spawning.
        let wrong_handle = ResumeHandle::new(
            BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            "claude-uuid-1",
        );
        let err = adapter
            .resume(wrong_handle, SessionSpec::new("tab-1", PathBuf::from(".")))
            .await
            .expect_err("wrong backend must fail");
        assert!(matches!(
            err,
            AgentError::InvalidResumeHandle {
                expected: BackendId::Omp,
                found: BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
            }
        ));
    }
}
