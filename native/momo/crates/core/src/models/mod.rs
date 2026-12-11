//! The model setup assistant's research run (was `ModelSetupRunner` of `src/main/model-setup-runner.ts`): one stock
//! `omp --mode rpc` job with only web_search and read, prompted once. RPC mode, not `-p`: print mode reads piped
//! stdin to its end before it starts, so it cannot keep the open stdin pipe whose end is what ends an omp. The
//! session events stream as JSON lines; the terminal `prompt_result` ends the run, and the last assistant
//! `message_end` carries the reply (`stream`).
//!
//! `stats::model_setup` uses the typed `ResearchLaunch` for each caller's run. The shared TypeScript contract
//! validates the request, builds the prompt and parses the plan (`src/shared/model-setup.ts`). The core lays the
//! launch's own variables over the stock omp environment with `omp_run_env`.
//!
//! `models.setupRun` answers once the omp started. From then on the run reports by events and `models.setupStop`
//! asks it to end:
//! - `models.setupProgress` `{run, activity: {tool, detail?}}`: each tool call;
//! - `models.setupDone` `{run, reply}` or `{run, error, stderr?, cancelled?}`: once, when the outcome is known or
//!   the omp is gone.
//!
//! Once the run is over its omp's stdin closes, which ends omp; one that stays is asked to end `EXIT_GRACE` later
//! and killed `KILL_GRACE` after that. The omp never outlives the core: `kill_on_drop`, the core's job object
//! (Windows) and its process group (POSIX, which main kills) see to that.
//!
//! `models.bootSelector {bin, version, port, fallback}` answers with the selector for an unauthenticated
//! boot. For each `bin@version`, only the first request asks its port for `launch {script, cwd, env}`;
//! a failed probe tells that port `warn` with the detail and caches `fallback`.
//!
//! `models.localEngines.*` keeps a models.yml provider for each local inference engine that answers (`detect.rs`).

mod boot;
mod claude_route;
mod detect;
mod engines;
mod file;
pub(crate) mod ipc;
mod release_dates;
mod stream;

use momo_base::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::fs::error::uv_code;
use crate::fs::order::js_trim;
use crate::run::{KILL_GRACE, Runner, terminate};
use crate::server::{Call, Events, Fault, Registry, Reply, Scope};
pub(crate) use stream::Activity;
use stream::{Outcome, Stream};

/// stderr kept for messages: its start.
const STDERR_KEPT: usize = 64 * 1024;
/// How long an omp whose run is over may take to exit once its stdin closed.
const EXIT_GRACE: Duration = Duration::from_secs(5);

pub fn register(registry: &mut Registry) {
    file::register(registry);
    claude_route::register(registry);
    detect::register(registry);
    ipc::register(registry);
    registry.add("models.releaseDates", release_dates::handle);
    registry.add("models.bootSelector", boot::handle);
    registry.add("models.probeLocalEngine", engines::handle);
    registry.add("models.setupRun", |call| Box::pin(setup_run(call)));
    registry.add("models.setupStop", |call| {
        Box::pin(async move { setup_stop(&call) })
    });
}

/// Why a run was asked to end before its outcome.
#[derive(Clone, Copy)]
enum Asked {
    Cancelled,
    TimedOut,
}

/// What reaches a run from outside its task.
#[derive(Default)]
struct Control {
    stop: Notify,
    /// The last ask counts, as it did in the TypeScript.
    asked: Mutex<Option<Asked>>,
}

impl Control {
    fn cancel(&self) {
        *self.asked.relock() = Some(Asked::Cancelled);
        self.stop.notify_one();
    }
}

/// The runs whose outcome is not known yet, by the name main gave each.
static RUNS: LazyLock<Mutex<HashMap<String, Arc<Control>>>> = LazyLock::new(Default::default);

/// Launch contract shared by the event-based models service and a caller-owned stats run.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResearchLaunch {
    pub(crate) bin: String,
    pub(crate) env: BTreeMap<String, String>,
    pub(crate) cwd: std::path::PathBuf,
    pub(crate) research_model: String,
    pub(crate) prompt: String,
    pub(crate) timeout_ms: u64,
}

impl ResearchLaunch {
    async fn with_environment(mut self) -> Self {
        self.env = crate::run::omp_run_env(&self.bin, &self.env).await;
        self
    }

    /// Own the child through its outcome, including a stop issued during environment resolution.
    /// Once its answer is known, drain/close the child as for the event-based caller.
    pub(crate) async fn run(
        self,
        stop: &Scope,
        progress: impl FnMut(&Activity),
    ) -> Result<Ended, Fault> {
        let params = tokio::select! {
            biased;
            () = stop.on_cancel() => return Err(Fault::cancelled()),
            params = self.with_environment() => params,
        };
        let timeout = Duration::from_millis(params.timeout_ms);
        let mut child = Research::start(params)?;
        let control = Control::default();
        let ended = {
            let work = child.until_ended(&control, timeout, progress);
            tokio::pin!(work);
            tokio::select! {
                ended = &mut work => ended,
                () = stop.on_cancel() => {
                    control.cancel();
                    work.await
                }
            }
        };
        tokio::spawn(child.leave());
        Ok(ended)
    }
}

#[derive(Deserialize)]
struct RunParams {
    run: String,
    #[serde(flatten)]
    launch: ResearchLaunch,
}

#[derive(Serialize)]
struct Started {}

async fn setup_run(call: Call) -> Result<Reply, Fault> {
    let RunParams { run, launch } = call.params()?;
    let params = launch.with_environment().await;
    let control = Arc::new(Control::default());
    let timeout = Duration::from_millis(params.timeout_ms);
    {
        let mut runs = RUNS.relock();
        if runs.contains_key(&run) {
            return Err(Fault::new(
                "invalid_params",
                "This research run was started before",
            ));
        }
        runs.insert(run.clone(), Arc::clone(&control));
    }
    let research = match Research::start(params) {
        Ok(research) => research,
        Err(fault) => {
            RUNS.relock().remove(&run);
            return Err(fault);
        }
    };
    tokio::spawn(research.report(run, control, timeout, call.events.clone()));
    Reply::json(&Started {})
}

#[derive(Deserialize)]
struct StopParams {
    run: String,
}

#[derive(Serialize)]
struct Stopped {
    stopped: bool,
}

/// Asks a run to end; `stopped` is false when its outcome is already known (or the core never had it).
fn setup_stop(call: &Call) -> Result<Reply, Fault> {
    let StopParams { run } = call.params()?;
    let control = RUNS.relock().get(&run).cloned();
    if let Some(control) = &control {
        control.cancel();
    }
    Reply::json(&Stopped {
        stopped: control.is_some(),
    })
}

#[derive(Serialize)]
struct Progress<'a> {
    run: &'a str,
    activity: &'a Activity,
}

#[derive(Serialize)]
struct Done<'a> {
    run: &'a str,
    #[serde(flatten)]
    ended: Ended,
}

/// How a run ended.
#[derive(Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Ended {
    Reply {
        reply: String,
    },
    Failed {
        error: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        stderr: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        cancelled: bool,
    },
}

/// A research omp that was started.
struct Research {
    child: Child,
    /// Writes the input and keeps the pipe; ended (`close_stdin`) once omp is to exit.
    stdin: Option<JoinHandle<ChildStdin>>,
    stdout: ChildStdout,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// Ends with stderr's end.
    stderr_read: JoinHandle<()>,
}

impl Research {
    fn start(params: ResearchLaunch) -> Result<Research, Fault> {
        let input = stream::input(&params.prompt).map_err(Fault::internal)?;
        let runner = Runner {
            bin: params.bin,
            args: Vec::new(),
            env: params.env,
            timeout_ms: params.timeout_ms,
            max_bytes: STDERR_KEPT,
            ..Default::default()
        };
        // A `.cmd` omp (npm's shim on Windows) starts through cmd.exe, each argument escaped for it: the standard
        // library does both for a batch file.
        let mut command = Command::new(&runner.bin);
        command
            .args(stream::args(&params.research_model))
            .current_dir(&params.cwd)
            .env_clear()
            // stdin stays an open pipe: RPC mode exits when it closes, so the research never outlives the core.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        runner.environment(&mut command, &[]);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| {
            Fault::new(
                "spawn_failed",
                format!("spawn {} {}", runner.bin, uv_code(&error)),
            )
        })?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(Fault::new("internal", "the process's pipes were not open"));
        };
        let kept = Arc::new(Mutex::new(Vec::new()));
        let stderr_read = tokio::spawn(keep_start(stderr, Arc::clone(&kept)));
        // Beside the reads: a prompt larger than the pipe is taken only as omp reads it. An omp that ended before it
        // read everything closes the pipe; its exit says so, not this write.
        let stdin = tokio::spawn(async move {
            let _ = stdin.write_all(input.as_bytes()).await;
            let _ = stdin.flush().await;
            stdin
        });
        Ok(Research {
            child,
            stdin: Some(stdin),
            stdout,
            stderr: kept,
            stderr_read,
        })
    }

    /// Runs to the outcome, tells main, then sees the omp out.
    async fn report(
        mut self,
        run: String,
        control: Arc<Control>,
        timeout: Duration,
        events: Events,
    ) {
        let told = |activity: &Activity| {
            events.send(
                "models.setupProgress",
                &Progress {
                    run: &run,
                    activity,
                },
            );
        };
        let ended = self.until_ended(&control, timeout, told).await;
        // Told before the run leaves the table: a stop that finds no run finds its outcome already sent.
        events.send("models.setupDone", &Done { run: &run, ended });
        RUNS.relock().remove(&run);
        self.leave().await;
    }

    fn close_stdin(&mut self) {
        if let Some(stdin) = self.stdin.take() {
            // Still writing: the write is dropped with the pipe. Done: the pipe goes with this handle.
            stdin.abort();
        }
    }

    /// stdin closed and SIGTERM, as the TypeScript's stop; the moment it is killed if it has not exited.
    fn ask_to_end(&mut self) -> Instant {
        self.close_stdin();
        terminate(&mut self.child);
        Instant::now() + KILL_GRACE
    }

    fn stderr_text(&self) -> Option<String> {
        let kept = self.stderr.relock();
        let text = String::from_utf8_lossy(&kept);
        let text = js_trim(&text);
        (!text.is_empty()).then(|| text.to_owned())
    }

    /// Reads omp's stdout until the stream holds an outcome, or until omp is gone: by itself, at a stop, or past
    /// `timeout`. `told` hears each tool call.
    async fn until_ended(
        &mut self,
        control: &Control,
        timeout: Duration,
        mut told: impl FnMut(&Activity),
    ) -> Ended {
        let mut stream = Stream::default();
        let mut read_line = |stream: &mut Stream, line: &[u8]| {
            if stream.push(&String::from_utf8_lossy(line))
                && let Some(activity) = &stream.activity
            {
                told(activity);
            }
        };
        let mut unread: Vec<u8> = Vec::new();
        let mut chunk = vec![0; 64 * 1024];
        let deadline = tokio::time::sleep(timeout);
        tokio::pin!(deadline);
        let mut timed_out = false;
        let mut asked = false;
        let mut kill_at: Option<Instant> = None;
        // The exit code, and until when the pipes are still read: something omp started may hold them open.
        let mut exit: Option<(Option<i32>, Instant)> = None;
        let mut reading = true;
        loop {
            tokio::select! {
                read = self.stdout.read(&mut chunk), if reading => match read {
                    Ok(0) | Err(_) => {
                        reading = false;
                        read_line(&mut stream, &unread);
                    }
                    Ok(read) => {
                        let mut scanned = unread.len();
                        unread.extend_from_slice(&chunk[..read]);
                        while let Some(at) = unread[scanned..].iter().position(|byte| *byte == b'\n') {
                            let end = scanned + at;
                            read_line(&mut stream, &unread[..end]);
                            unread.drain(..=end);
                            scanned = 0;
                        }
                    }
                },
                status = self.child.wait(), if exit.is_none() => {
                    let code = status.ok().and_then(|status| status.code());
                    exit = Some((code, Instant::now() + KILL_GRACE));
                    kill_at = None;
                }
                () = control.stop.notified(), if !asked && exit.is_none() => {
                    asked = true;
                    kill_at = Some(self.ask_to_end());
                }
                () = &mut deadline, if !timed_out => {
                    timed_out = true;
                    *control.asked.relock() = Some(Asked::TimedOut);
                    if !asked && exit.is_none() {
                        asked = true;
                        kill_at = Some(self.ask_to_end());
                    }
                }
                () = until(kill_at) => {
                    kill_at = None;
                    let _ = self.child.start_kill();
                }
                () = until(exit.map(|(_, read_until)| read_until)), if reading => {
                    reading = false;
                    read_line(&mut stream, &unread);
                }
            }
            match stream.outcome.take() {
                Some(Outcome::Reply(reply)) => return Ended::Reply { reply },
                Some(Outcome::Failed(error)) => {
                    return Ended::Failed {
                        error,
                        stderr: self.stderr_text(),
                        cancelled: false,
                    };
                }
                None => {}
            }
            if let Some((code, read_until)) = exit
                && !reading
            {
                let _ = tokio::time::timeout_at(read_until, &mut self.stderr_read).await;
                let stderr = self.stderr_text();
                let why = *control.asked.relock();
                return match why {
                    Some(Asked::Cancelled) => Ended::Failed {
                        error: "Research cancelled".to_owned(),
                        stderr,
                        cancelled: true,
                    },
                    Some(Asked::TimedOut) => Ended::Failed {
                        error: format!(
                            "Model research timed out after {} minutes",
                            timeout.as_secs() / 60
                        ),
                        stderr,
                        cancelled: false,
                    },
                    None => {
                        let code =
                            code.map_or_else(|| "signal".to_owned(), |code| code.to_string());
                        let said = stderr
                            .as_deref()
                            .and_then(|stderr| stderr.split('\n').next())
                            .map(|line| format!(": {line}"))
                            .unwrap_or_default();
                        Ended::Failed {
                            error: format!(
                                "omp exited ({code}) before the research finished{said}"
                            ),
                            stderr,
                            cancelled: false,
                        }
                    }
                };
            }
        }
    }

    /// The run is over: closing stdin ends omp; one that stays is asked to end, then killed.
    async fn leave(mut self) {
        self.close_stdin();
        if self.exits_within(EXIT_GRACE).await {
            return;
        }
        terminate(&mut self.child);
        if self.exits_within(KILL_GRACE).await {
            return;
        }
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
    }

    /// Whether omp exits within `limit`. Its stdout is read meanwhile, so a full pipe never holds it.
    async fn exits_within(&mut self, limit: Duration) -> bool {
        let Research { child, stdout, .. } = self;
        let reading = async {
            let mut chunk = vec![0; 16 * 1024];
            while let Ok(read) = stdout.read(&mut chunk).await
                && read > 0
            {}
            std::future::pending::<()>().await;
        };
        tokio::select! {
            _ = child.wait() => true,
            () = reading => true,
            () = tokio::time::sleep(limit) => false,
        }
    }
}

/// Resolves at `at`; never without one.
async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Reads `pipe` to its end, keeping its first `STDERR_KEPT` bytes in `kept`.
async fn keep_start(mut pipe: impl AsyncRead + Unpin, kept: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = vec![0; 16 * 1024];
    while let Ok(read) = pipe.read(&mut chunk).await
        && read > 0
    {
        let mut kept = kept.relock();
        let room = STDERR_KEPT - kept.len();
        kept.extend_from_slice(&chunk[..read.min(room)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

    type Lines = BufReader<ReadHalf<DuplexStream>>;

    /// The core over an in-process pipe, as main speaks to it.
    async fn core() -> (Lines, WriteHalf<DuplexStream>) {
        let (client, server) = tokio::io::duplex(1 << 16);
        let (server_read, server_write) = tokio::io::split(server);
        let mut registry = Registry::default();
        register(&mut registry);
        tokio::spawn(crate::serve(server_read, server_write, registry));
        let (client_read, client_write) = tokio::io::split(client);
        let mut lines = BufReader::new(client_read);
        assert_eq!(next(&mut lines).await["event"], "ready");
        (lines, client_write)
    }

    /// The next frame, past the disk-full list main hears first.
    async fn next(lines: &mut Lines) -> Value {
        loop {
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(60), lines.read_line(&mut line))
                .await
                .expect("the core sent nothing for 60 s")
                .unwrap();
            let frame = serde_json::from_str(&line).unwrap();
            if !crate::disk::full::is_state(&frame) {
                return frame;
            }
        }
    }

    async fn send(write: &mut WriteHalf<DuplexStream>, id: u64, method: &str, params: Value) {
        let frame = format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        );
        write.write_all(frame.as_bytes()).await.unwrap();
    }

    /// Every frame up to the run's `models.setupDone`, which is the last.
    async fn until_done(lines: &mut Lines) -> Vec<Value> {
        let mut frames = Vec::new();
        loop {
            frames.push(next(lines).await);
            if frames
                .last()
                .is_some_and(|frame| frame["event"] == "models.setupDone")
            {
                return frames;
            }
        }
    }

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("momo-core-models-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A stand-in omp in `dir`, a folder with a space in its name: a shell script, or on Windows a `.cmd` as npm's
    /// shim is. The script is written by a process of its own on POSIX, so that no process this test binary starts
    /// meanwhile holds it open for writing (exec would refuse it).
    fn stand_in(dir: &std::path::Path, sh: &str, cmd: &str) -> String {
        let folder = dir.join("fake omp");
        std::fs::create_dir_all(&folder).unwrap();
        if cfg!(windows) {
            let path = folder.join("omp.cmd");
            std::fs::write(
                &path,
                format!("@echo off\r\n{}\r\n", cmd.replace('\n', "\r\n")),
            )
            .unwrap();
            return path.to_string_lossy().into_owned();
        }
        let path = folder.join("omp").to_string_lossy().into_owned();
        let written = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                sh,
                &path,
            ])
            .status()
            .unwrap();
        assert!(written.success());
        path
    }

    fn start(run: &str, bin: &str, dir: &std::path::Path, timeout_ms: u64) -> Value {
        let env: BTreeMap<String, String> = std::env::vars().collect();
        json!({
            "run": run, "bin": bin, "env": env, "cwd": dir.to_string_lossy(),
            "researchModel": "anthropic/claude-opus-4-1", "prompt": "Pick \"models\"\nplease", "timeoutMs": timeout_ms,
        })
    }

    async fn wait_for(file: &std::path::Path) {
        for _ in 0..3000 {
            if file.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} never appeared", file.display());
    }

    #[tokio::test]
    async fn runs_omp_tells_its_tool_calls_and_its_reply_and_closes_its_stdin() {
        let dir = temp("reply");
        let frames = concat!(
            r#"echo {"type":"tool_execution_start","toolName":"web_search","args":{"query":"benchmarks"}}"#,
            "\n",
            r#"echo {"type":"message_end","message":{"role":"assistant","content":"the reply"}}"#,
            "\n",
            r#"echo {"type":"prompt_result","id":"model-setup","status":"completed"}"#,
            "\n",
        );
        let omp = stand_in(
            &dir,
            &format!(
                "printf '%s\\n' \"$@\" > args\nprintf '%s\\n' \"$OTEL_SDK_DISABLED\" \"$PATH\" > env\n{}cat > stdin\necho closed > closed",
                frames.replace("echo ", "echo '").replace('\n', "'\n")
            ),
            &format!(
                // No parenthesised block: a PATH entry such as `C:\Program Files (x86)\...` would close it early. The
                // redirection comes first so a value ending in a digit is never read as a handle number.
                ">args echo %*\n>env echo %OTEL_SDK_DISABLED%\n>>env echo %PATH%\n{frames}findstr \"^\" > stdin\necho closed > closed"
            ),
        );
        let (mut lines, mut write) = core().await;
        send(
            &mut write,
            1,
            "models.setupRun",
            start("reply", &omp, &dir, 60_000),
        )
        .await;
        let frames = until_done(&mut lines).await;
        let answer = frames.iter().find(|frame| frame["id"] == 1).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        let events: Vec<&Value> = frames
            .iter()
            .filter(|frame| frame["id"].is_null())
            .collect();
        assert_eq!(
            events,
            [
                &json!({ "event": "models.setupProgress", "data": {
                    "run": "reply", "activity": { "tool": "web_search", "detail": "benchmarks" },
                } }),
                &json!({ "event": "models.setupDone", "data": { "run": "reply", "reply": "the reply" } }),
            ]
        );
        // Its stdin closes once the run is over, which is what ends a real omp.
        wait_for(&dir.join("closed")).await;
        let args = std::fs::read_to_string(dir.join("args")).unwrap();
        assert!(args.contains("--model"), "{args}");
        assert!(args.contains("anthropic/claude-opus-4-1"), "{args}");
        assert!(args.contains("web_search,read"), "{args}");
        // Main sent its own variables; the core laid them out as every omp it starts: telemetry off, omp's folder last
        // on the PATH.
        let env = std::fs::read_to_string(dir.join("env")).unwrap();
        let mut env = env.lines().map(str::trim);
        assert_eq!(env.next(), Some("true"));
        let folder = std::path::Path::new(&omp)
            .parent()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            env.next().is_some_and(|path| path.contains(&folder)),
            "{folder}"
        );
        let stdin = std::fs::read_to_string(dir.join("stdin")).unwrap();
        let sent: Vec<Value> = stdin
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(sent.len(), 2, "{stdin}");
        assert_eq!(sent[0]["type"], "set_event_filter");
        assert_eq!(
            sent[1],
            json!({ "id": "model-setup", "type": "prompt", "message": "Pick \"models\"\nplease" })
        );
        // Its outcome is known: nothing is left to stop.
        send(&mut write, 2, "models.setupStop", json!({ "run": "reply" })).await;
        assert_eq!(
            next(&mut lines).await["result"],
            json!({ "stopped": false })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_omp_that_exits_early_is_reported_with_its_code_and_what_it_said() {
        let dir = temp("exit");
        let omp = stand_in(&dir, "echo boom >&2\nexit 3", ">&2 echo boom\nexit /b 3");
        let (mut lines, mut write) = core().await;
        send(
            &mut write,
            1,
            "models.setupRun",
            start("exit", &omp, &dir, 60_000),
        )
        .await;
        let frames = until_done(&mut lines).await;
        assert_eq!(
            frames.last().unwrap()["data"],
            json!({
                "run": "exit", "error": "omp exited (3) before the research finished: boom", "stderr": "boom",
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_omp_past_its_budget_is_ended_and_reported_as_timed_out() {
        let dir = temp("timeout");
        // Neither answers nor reads its stdin. On Windows the ping outlives the ended cmd.exe and holds its pipes.
        let omp = stand_in(&dir, "exec sleep 30", "ping -n 8 127.0.0.1 >nul");
        let (mut lines, mut write) = core().await;
        send(
            &mut write,
            1,
            "models.setupRun",
            start("timeout", &omp, &dir, 300),
        )
        .await;
        let frames = until_done(&mut lines).await;
        assert_eq!(
            frames.last().unwrap()["data"],
            json!({ "run": "timeout", "error": "Model research timed out after 0 minutes" })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_stopped_run_is_reported_as_cancelled_once_its_omp_is_gone() {
        let dir = temp("stop");
        let omp = stand_in(
            &dir,
            "echo started > started\ncat > /dev/null",
            "echo started > started\nfindstr \"^\" > nul",
        );
        let (mut lines, mut write) = core().await;
        send(
            &mut write,
            1,
            "models.setupRun",
            start("stop", &omp, &dir, 60_000),
        )
        .await;
        wait_for(&dir.join("started")).await;
        send(&mut write, 2, "models.setupStop", json!({ "run": "stop" })).await;
        let frames = until_done(&mut lines).await;
        let stopped = frames.iter().find(|frame| frame["id"] == 2).unwrap();
        assert_eq!(stopped["result"], json!({ "stopped": true }));
        assert_eq!(
            frames.last().unwrap()["data"],
            json!({ "run": "stop", "error": "Research cancelled", "cancelled": true })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_omp_that_cannot_start_fails_the_request_in_node_s_words() {
        let dir = temp("missing");
        let omp = dir.join("no-such-omp").to_string_lossy().into_owned();
        let (mut lines, mut write) = core().await;
        send(
            &mut write,
            1,
            "models.setupRun",
            start("missing", &omp, &dir, 60_000),
        )
        .await;
        let answer = next(&mut lines).await;
        assert_eq!(
            answer["error"],
            json!({ "code": "spawn_failed", "message": format!("spawn {omp} ENOENT") })
        );
        // Nothing of it stays: the same name starts again.
        send(
            &mut write,
            2,
            "models.setupRun",
            start("missing", &omp, &dir, 60_000),
        )
        .await;
        assert_eq!(next(&mut lines).await["error"]["code"], "spawn_failed");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
