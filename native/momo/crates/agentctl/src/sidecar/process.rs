//! Starting one omp and the tasks that serve it: the writer of its stdin, the owner of the child (its exit, the
//! signals asked of it) and the readers of its two pipes. The lane assembles the command from its launch snapshot and the
//! machine's inputs (`sidecar.launched`); a `.cmd` shim on Windows runs as node's `shell: true` runs it.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, watch};

use super::frames::Lines;
use super::stop::{Proc, Signal, StdinMsg, Timing};
use crate::fs::error::uv_code;
use crate::run::{Runner, terminate};

/// The fully assembled spawn, with any Windows shell quoting already applied.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Start {
    pub bin: String,
    pub args: Vec<String>,
    /// The child's whole environment: nothing of the core's own is added.
    pub env: BTreeMap<String, String>,
    pub cwd: String,
    /// A `.cmd`/`.bat` shim (Windows): `bin` and `args` are already quoted for `cmd.exe`, which runs the line.
    #[serde(default)]
    #[cfg_attr(not(windows), allow(dead_code))]
    pub shell: bool,
}

/// How a child ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Exit {
    /// The exit code; none for a process a signal ended.
    pub code: Option<i64>,
    pub signal: Option<i32>,
}

/// A started omp: its shared handle and the pipes the lane reads.
pub struct Started {
    pub proc: Arc<Proc>,
    pub priority_error: Option<std::io::Error>,
    /// True only for an OS wait status, not the synthetic failure the crash reporter also consumes.
    pub confirmed_exit: watch::Receiver<bool>,
    pub stdout: ChildStdout,
    pub stderr: ChildStderr,
}

/// node's name for a signal number (`child.on("exit", (code, signal))`).
pub fn signal_name(signal: i32) -> String {
    #[cfg(unix)]
    {
        let table = [
            (libc::SIGHUP, "SIGHUP"),
            (libc::SIGINT, "SIGINT"),
            (libc::SIGQUIT, "SIGQUIT"),
            (libc::SIGILL, "SIGILL"),
            (libc::SIGTRAP, "SIGTRAP"),
            (libc::SIGABRT, "SIGABRT"),
            (libc::SIGBUS, "SIGBUS"),
            (libc::SIGFPE, "SIGFPE"),
            (libc::SIGKILL, "SIGKILL"),
            (libc::SIGUSR1, "SIGUSR1"),
            (libc::SIGSEGV, "SIGSEGV"),
            (libc::SIGUSR2, "SIGUSR2"),
            (libc::SIGPIPE, "SIGPIPE"),
            (libc::SIGALRM, "SIGALRM"),
            (libc::SIGTERM, "SIGTERM"),
        ];
        if let Some((_, name)) = table.iter().find(|(number, _)| *number == signal) {
            return (*name).to_owned();
        }
    }
    format!("SIG{signal}")
}

pub fn omp_command(
    bin: &str,
    args: &[impl AsRef<str>],
    #[cfg_attr(not(windows), allow(unused_variables))] shell: bool,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> Command {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt as _;
    let mut command;
    #[cfg(windows)]
    if shell {
        let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        command = Command::new(shell);
        let mut line = bin.to_owned();
        for arg in args {
            line.push(' ');
            line.push_str(arg.as_ref());
        }
        command.as_std_mut().raw_arg(format!("/d /s /c \"{line}\""));
    } else {
        command = Command::new(bin);
        command.args(args.iter().map(AsRef::as_ref));
    }
    #[cfg(not(windows))]
    {
        command = Command::new(bin);
        command.args(args.iter().map(AsRef::as_ref));
    }
    command.current_dir(cwd);
    command
        .env_clear()
        // Open pipes: omp exits when its stdin closes, so it never outlives the core.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Runner::apply_environment(env, &mut command);
    command
}

/// The failure of a start, as node worded it (`spawn <bin> ENOENT`).
fn refused(start: &Start, error: &std::io::Error) -> String {
    format!("spawn {} {}", start.bin, uv_code(error))
}

/// Bounded capacity for pending stdin writes to one `omp` process.
const STDIN_CHANNEL_CAPACITY: usize = 512;
/// Bounded capacity for stop signals sent to the child owner task.
const SIGNAL_CHANNEL_CAPACITY: usize = 16;

/// Writes the lines to the omp's stdin in order; the pipe closes at `End` or when the omp is gone.
async fn write_stdin(mut stdin: ChildStdin, mut msgs: mpsc::Receiver<StdinMsg>) {
    while let Some(msg) = msgs.recv().await {
        match msg {
            StdinMsg::Line(line) => {
                if stdin.write_all(&line).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
            StdinMsg::End => break,
        }
    }
}

/// Starts the omp. `on_exit` runs once, when the child exited (and before `Proc::exited` is read by anything that
/// waits on the lane's own message: the flag turns true first).
pub fn start(
    start: &Start,
    timing: Timing,
    on_exit: impl FnOnce(Exit) + Send + 'static,
) -> Result<Started, String> {
    let mut cmd = omp_command(&start.bin, &start.args, start.shell, &start.cwd, &start.env);
    crate::run::strip_test_env(cmd.as_std_mut());
    #[cfg(unix)]
    crate::sys::own_group(cmd.as_std_mut());
    #[cfg(windows)]
    let job_tag = start.env.get(crate::procs::SESSION_TAG_ENV);
    #[cfg(windows)]
    let flags = if job_tag.is_some() {
        0x0000_0004 /* CREATE_SUSPENDED */
    } else {
        0
    };
    #[cfg(not(windows))]
    let flags = 0;
    let (mut child, priority_error) =
        crate::sys::spawn_low_priority(&mut cmd, flags).map_err(|e| refused(start, &e))?;
    #[cfg(windows)]
    if let Some(tag) = job_tag {
        let attached = (|| {
            let handle = child
                .raw_handle()
                .ok_or_else(|| std::io::Error::other("missing child handle"))?;
            let pid = child
                .id()
                .ok_or_else(|| std::io::Error::other("missing child pid"))?;
            let tree = crate::sys::ProcessTree::outliving(handle)?;
            crate::procs::track_session_job(tag, Arc::new(tree));
            crate::sys::resume_process(pid)
        })();
        if let Err(error) = attached {
            let _ = child.start_kill();
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            return Err(refused(start, &error));
        }
    }
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(format!("spawn {} the pipes were not open", start.bin));
    };
    let pid = child.id();
    // What the omp starts in its group stays its session's where the system hides that program's environment.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if let (Some(pid), Some(tag)) = (pid, start.env.get(crate::procs::SESSION_TAG_ENV)) {
        crate::procs::started_session_omp(pid, tag);
    }
    let (lines, written) = mpsc::channel(STDIN_CHANNEL_CAPACITY);
    tokio::spawn(write_stdin(stdin, written));
    let (signals, mut asked) = mpsc::channel::<Signal>(SIGNAL_CHANNEL_CAPACITY);
    let (exit, exited) = watch::channel(false);
    let (proof, confirmed_exit) = watch::channel(false);
    tokio::spawn(async move {
        let status = loop {
            tokio::select! {
                status = child.wait() => break status,
                Some(Signal::Term) = asked.recv() => terminate(&mut child),
            }
        };
        let info = record_wait(status, &proof);
        exit.send_replace(true);
        on_exit(info);
    });
    Ok(Started {
        proc: Proc::new(pid, exited, lines, signals, timing),
        priority_error,
        confirmed_exit,
        stdout,
        stderr,
    })
}

fn record_wait(
    status: std::io::Result<std::process::ExitStatus>,
    proof: &watch::Sender<bool>,
) -> Exit {
    match status {
        Ok(status) => {
            proof.send_replace(true);
            exit_of(status)
        }
        Err(_) => Exit {
            code: Some(1),
            signal: None,
        },
    }
}

#[cfg(test)]
#[test]
fn a_wait_error_reports_a_crash_but_never_confirms_the_child_exited() {
    let (proof, receipt) = watch::channel(false);
    let report = record_wait(Err(std::io::Error::other("failed to reap child")), &proof);
    drop(proof);
    assert_eq!(report.code, Some(1));
    assert!(!*receipt.borrow());
}

#[cfg(unix)]
fn exit_of(status: std::process::ExitStatus) -> Exit {
    use std::os::unix::process::ExitStatusExt;
    Exit {
        code: status.code().map(i64::from),
        signal: status.signal(),
    }
}

#[cfg(windows)]
fn exit_of(status: std::process::ExitStatus) -> Exit {
    // Node reports the 32-bit code unsigned (`3221225786`), not as the signed number Rust's `code()` gives.
    Exit {
        code: status.code().map(|code| i64::from(code as u32)),
        signal: None,
    }
}

/// Reads the omp's stderr to its end, handing each chunk (decoded as node decodes a chunk) to `each` after the exit
/// hold saw it. Returns when the pipe closed.
pub async fn pump_stderr(mut stderr: ChildStderr, proc: Arc<Proc>, mut each: impl FnMut(String)) {
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        match stderr.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                let text = String::from_utf8_lossy(&buffer[..n]).into_owned();
                proc.feed_stderr(&text);
                each(text);
            }
        }
    }
}

/// Reads the omp's stdout to its end, handing each line (its end cut off) to `each`.
pub async fn pump_stdout(mut stdout: ChildStdout, mut each: impl FnMut(&[u8])) {
    let mut buffer = vec![0u8; 64 * 1024];
    let mut lines = Lines::default();
    loop {
        match stdout.read(&mut buffer).await {
            Ok(0) | Err(_) => {
                lines.finish(&mut each);
                return;
            }
            Ok(n) => lines.push(&buffer[..n], &mut each),
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// A `.cmd` omp (npm's shim), in a folder with a space, started as node's `shell: true` starts it: through
    /// `cmd.exe /d /s /c "<bin> <args>"`, `bin` and each argument already quoted as main sends them.
    #[tokio::test]
    async fn runs_a_cmd_shim_through_cmd_exe_with_the_quoting_main_sent() {
        let dir = std::env::temp_dir().join(format!("momo-core-shim-{}", std::process::id()));
        let folder = dir.join("fake omp");
        std::fs::create_dir_all(&folder).unwrap();
        let shim = folder.join("omp.cmd");
        std::fs::write(
            &shim,
            "@echo off\r\necho %* > args.txt\r\necho up\r\nfindstr \"^\" > nul\r\n",
        )
        .unwrap();
        let how = Start {
            bin: format!("\"{}\"", shim.display()),
            args: vec!["\"--mode\"".into(), "\"rpc-ui\"".into(), "\"a b\"".into()],
            env: std::env::vars().collect(),
            cwd: folder.to_string_lossy().into_owned(),
            shell: true,
        };
        let (exit_tx, exit_rx) = tokio::sync::oneshot::channel();
        let started = start(&how, Timing::default(), move |exit| {
            let _ = exit_tx.send(exit);
        })
        .unwrap();
        let (up_tx, up_rx) = tokio::sync::oneshot::channel();
        let mut up = Some(up_tx);
        tokio::spawn(pump_stdout(started.stdout, move |line| {
            if line == b"up"
                && let Some(up) = up.take()
            {
                let _ = up.send(());
            }
        }));
        tokio::spawn(pump_stderr(
            started.stderr,
            Arc::clone(&started.proc),
            |_| {},
        ));
        tokio::time::timeout(std::time::Duration::from_secs(30), up_rx)
            .await
            .unwrap()
            .unwrap();
        let args = std::fs::read_to_string(folder.join("args.txt")).unwrap();
        assert_eq!(args.trim(), "\"--mode\" \"rpc-ui\" \"a b\"");
        // Its stdin ends: the shim ends with it.
        started.proc.stop(std::time::Duration::from_secs(10));
        let exit = tokio::time::timeout(std::time::Duration::from_secs(30), exit_rx)
            .await
            .unwrap()
            .unwrap();
        // `findstr` found no line to match at the end of input, so the shim's own code is 1: what matters is that it ended.
        assert!(exit.code.is_some(), "{exit:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;

    /// A tab's omp leads a process group of its own, which a stop kills (`sys::own_group`, started by `posix_spawn`).
    #[tokio::test]
    async fn an_omp_leads_a_process_group_of_its_own() {
        let how = Start {
            bin: "/bin/sh".into(),
            args: vec!["-c".into(), "echo $$ $(ps -o pgid= -p $$)".into()],
            env: std::env::vars().collect(),
            cwd: std::env::temp_dir().to_string_lossy().into_owned(),
            shell: false,
        };
        let mut child = start(&how, Timing::default(), |_| {}).unwrap();
        let mut text = String::new();
        child.stdout.read_to_string(&mut text).await.unwrap();
        child
            .confirmed_exit
            .wait_for(|exited| *exited)
            .await
            .unwrap();
        let ids: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(ids.len(), 2, "{text}");
        assert_eq!(ids[0], ids[1], "the omp does not lead its group: {text}");
    }
}
