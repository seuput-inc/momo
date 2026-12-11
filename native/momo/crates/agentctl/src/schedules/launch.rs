//! A scheduled run's omp (was `ompRunLauncher` of `src/main/schedules.ts`): `omp -p [--model m] [--yolo]` under the
//! supervisor (`supervise.rs`, this binary in its `--supervise` mode), the prompt file as its stdin, stdout and
//! stderr appended to the run's log. omp reads a piped stdin as its prompt and never watches it for its end, so the
//! supervisor hands it the prompt file and ends omp's whole process tree when its own stdin closes: a stop
//! (`schedules.launchStop`), or the end of this process, however it ends.
//!
//! Main hands how to run with the request, as it does for git and gh: the supervisor's path, the omp and its
//! arguments (already spelled for a shell where a `.cmd` needs one), the run's own variables, the folder. It names the
//! run. With `omp` (the omp's own path) the core builds the whole environment (`momo_base::run::omp_run_env`): those
//! variables (main's since the core started, the proxy's, the extensions' and the Credit use switch's) over its spawn
//! environment, omp's and Bun's folders after its PATH, telemetry off; main reads no PATH for a run. `schedules.launch` answers once the supervisor was started (or could not be: then the run ends at once, as
//! node told a spawn's failure); `schedules.launchEnded` `{run, code, error?}` says how it ended.
//!
//! The supervisor leads a session of its own on POSIX: main kills this process's group once it is gone, and a
//! supervisor in it would die before it ended omp's tree. On Windows it is in this process's job, and omp's tree in
//! a job that ends with the supervisor.

use crate::relock::Relock;
use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::io::Write;
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use tokio::process::{ChildStdin, Command};

use crate::fs::error::uv_code;
use crate::run::Runner;
use crate::server::{Call, Fault, Registry, Reply};

/// The variable the supervisor reads its command from (`SPEC_ENV` in `supervise.rs`).
const SPEC_ENV: &str = "MOMO_SETUP_SPEC";

/// The stdin of each supervisor that runs, by the name main gave its run: closing it stops the run.
static RUNS: LazyLock<Mutex<HashMap<String, ChildStdin>>> = LazyLock::new(Default::default);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchParams {
    run: String,
    account_id: String,
    /// This binary, as main finds it (`nativeBinPath`).
    supervisor: String,
    file: String,
    args: Vec<String>,
    shell: bool,
    /// The omp itself (`file` may be a shell that runs it): `env` is then only the run's own variables.
    #[serde(default)]
    omp: Option<String>,
    env: BTreeMap<String, String>,
    cwd: String,
    /// The run's log, appended to.
    log: String,
    /// The file omp reads as its stdin.
    prompt: String,
    /// The log's first lines: the command and its folder.
    header: String,
}

#[derive(Serialize)]
struct Spec<'a> {
    file: &'a str,
    args: &'a [String],
    shell: bool,
    #[serde(rename = "inputFile")]
    input_file: &'a str,
}

#[derive(Serialize)]
struct Ended<'a> {
    run: &'a str,
    code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The run's whole environment: with `omp`, its own variables laid out as every omp the core starts gets them.
async fn run_env(params: &mut LaunchParams) {
    if let Some(bin) = &params.omp {
        params.env = crate::run::omp_run_env(bin, &params.env).await;
    }
}

fn launch(call: &Call, params: LaunchParams) -> Result<Reply, Fault> {
    let mut session = crate::agent::SessionSpec::new(&params.run, &params.cwd);
    session.account_id = Some(params.account_id);
    session.env = params.env;
    let env = crate::agent::backends::detect::resolve_effective_cli_env(
        crate::agent::BackendId::Omp,
        &session,
    )
    .map_err(|error| Fault::new("schedule_not_dispatched", error.to_string()))?;
    let spec = serde_json::to_string(&Spec {
        file: &params.file,
        args: &params.args,
        shell: params.shell,
        input_file: &params.prompt,
    })
    .map_err(|error| Fault::new("internal", error.to_string()))?;
    // A log that cannot be written (disk full, folder removed) must not stop the run: it goes on unlogged.
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .open(&params.log)
        .and_then(|mut log| log.write_all(params.header.as_bytes()).map(|()| log))
        .ok();
    // One file for both streams, so they keep their order of arrival.
    let output = || {
        log.as_ref()
            .and_then(|log| log.try_clone().ok())
            .map_or_else(Stdio::null, Stdio::from)
    };
    let runner = Runner {
        bin: params.supervisor,
        args: Vec::new(),
        env,
        timeout_ms: 0,
        max_bytes: 0,
        ..Default::default()
    };
    let mut command = Command::new(&runner.bin);
    command
        .arg("--supervise")
        .env_clear()
        .current_dir(&params.cwd)
        .stdin(Stdio::piped())
        .stdout(output())
        .stderr(output());
    runner.environment(&mut command, &[(SPEC_ENV, &spec)]);
    #[cfg(unix)]
    crate::sys::own_group(command.as_std_mut());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let events = call.events.clone();
    let run = params.run;
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            // Node told a spawn's failure as the child's `error` event: the run was started, and ended at once.
            let error = Some(format!("spawn {} {}", runner.bin, uv_code(&error)));
            events.send(
                "schedules.launchEnded",
                &Ended {
                    run: &run,
                    code: None,
                    error,
                },
            );
            return Reply::json(&());
        }
    };
    if let Some(stdin) = child.stdin.take() {
        RUNS.relock().insert(run.clone(), stdin);
    }
    tokio::spawn(async move {
        let status = child.wait().await;
        RUNS.relock().remove(&run);
        let code = status.ok().and_then(|status| status.code());
        events.send(
            "schedules.launchEnded",
            &Ended {
                run: &run,
                code,
                error: None,
            },
        );
    });
    Reply::json(&())
}

#[derive(Serialize)]
struct PrecheckSpec<'a> {
    file: &'a str,
    args: &'a [String],
    shell: bool,
}

/// What `pipe` printed, the first `max` bytes of it; read to its end so the command never blocks on a full pipe.
async fn kept(pipe: Option<impl tokio::io::AsyncRead + Unpin>, max: usize) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut kept = Vec::new();
    let Some(mut pipe) = pipe else {
        return kept;
    };
    let mut chunk = [0u8; 8192];
    while let Ok(read @ 1..) = pipe.read(&mut chunk).await {
        let room = max.saturating_sub(kept.len());
        kept.extend_from_slice(&chunk[..read.min(room)]);
    }
    kept
}

/// A schedule's precheck: `shell` (its program, its arguments, then the command) in `cwd`, under the supervisor as a
/// run's omp is, so a timeout, the app's quit or a crash of this process ends the command's whole tree. Yes when it
/// exited 0 within `timeout`; either way what it printed (the start of it), or why it could not run.
pub(super) async fn precheck(
    shell: &Runner,
    command: &str,
    cwd: &str,
    timeout: std::time::Duration,
    max_bytes: usize,
) -> (bool, String) {
    let mut args = shell.args.clone();
    args.push(command.to_owned());
    let spec = PrecheckSpec {
        file: &shell.bin,
        args: &args,
        shell: false,
    };
    let Ok(spec) = serde_json::to_string(&spec) else {
        return (false, "the precheck could not be written down".into());
    };
    let supervisor = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => return (false, format!("the supervisor cannot be found: {error}")),
    };
    let mut started = Command::new(&supervisor);
    started
        .arg("--supervise")
        .env_clear()
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    shell
        .clone()
        .resolved()
        .await
        .environment(&mut started, &[(SPEC_ENV, &spec)]);
    #[cfg(unix)]
    crate::sys::own_group(started.as_std_mut());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        started.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = match started.spawn() {
        Ok(child) => child,
        Err(error) => {
            return (
                false,
                format!("spawn {} {}", supervisor.display(), uv_code(&error)),
            );
        }
    };
    // Held for the whole check: the supervisor ends the command's tree when it closes.
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let ran = tokio::time::timeout(timeout, async {
        tokio::join!(
            kept(stdout, max_bytes),
            kept(stderr, max_bytes),
            child.wait()
        )
    })
    .await;
    drop(stdin);
    match ran {
        Ok((out, err, status)) => {
            let said = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out),
                String::from_utf8_lossy(&err)
            );
            let code = status.ok().and_then(|status| status.code());
            (code == Some(0), said.trim().to_owned())
        }
        Err(_) => {
            let _ = child.wait().await;
            (false, format!("it ran past {} s", timeout.as_secs()))
        }
    }
}

#[derive(Deserialize)]
struct StopParams {
    run: String,
}

pub fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "schedules.launch", |call| async move {
        let mut params: LaunchParams = call.params()?;
        run_env(&mut params).await;
        launch(&call, params)
    });
    momo_base::handle!(registry, "schedules.launchAgent", |call| async move {
        super::agent_run::launch(&call).await
    });
    momo_base::handle!(registry, "schedules.launchStop", |call| async move {
        let StopParams { run } = call.params()?;
        // The supervisor ends omp's tree as its stdin closes; a run that ended already has none.
        Reply::json(&(RUNS.relock().remove(&run).is_some() || super::agent_run::stop(&run)))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(omp: Option<&str>) -> LaunchParams {
        serde_json::from_value(serde_json::json!({
            "run": "1.1",
            "accountId": "a",
            "supervisor": "momo-core",
            "file": "/shell",
            "args": [],
            "shell": true,
            "omp": omp,
            "env": {"PATH": "/own/bin", "PI_NO_PTY": "1"},
            "cwd": "/",
            "log": "/log",
            "prompt": "/prompt",
            "header": "",
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn a_scheduled_omp_runs_over_the_spawn_environment_its_folder_after_the_path_and_telemetry_off()
     {
        use crate::fs::path::{DELIMITER, dirname};
        let bin = std::env::temp_dir()
            .join("momo-scheduled-omp")
            .join("omp")
            .to_string_lossy()
            .into_owned();
        let mut with_omp = params(Some(&bin));
        run_env(&mut with_omp).await;
        let path: Vec<&str> = with_omp.env["PATH"].split(DELIMITER).collect();
        assert_eq!(path.first(), Some(&"/own/bin"));
        assert!(path.contains(&dirname(cfg!(windows), &bin).as_str()));
        assert_eq!(with_omp.env["OTEL_SDK_DISABLED"], "true");
        assert_eq!(with_omp.env["PI_NO_PTY"], "1");
        // Without `omp` the environment is main's whole one, as it was.
        let mut whole = params(None);
        run_env(&mut whole).await;
        assert_eq!(whole.env.len(), 2);
    }
}
