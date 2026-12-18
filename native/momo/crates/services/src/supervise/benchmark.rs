//! A private supervisor result: one JSON header, then stock's stdout verbatim. Stderr has its own pipe.
//! Only a failure to start is refundable by the paired caller. A signal leaves exitCode null.
use super::{Event, SPEC_ENV, deadline, spawn_held, wait};
use momo_base::relock::Relock;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

const OUTPUT_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Benchmark {
    bin: String,
    cwd: String,
    args: Vec<String>,
    deadline_ms: u64,
}

impl Benchmark {
    pub(super) fn run(self, events: Sender<Event>, received: Receiver<Event>) -> i32 {
        let (header, stdout, stderr) = self
            .capture(events, received)
            .unwrap_or_else(|error| (json!({"notStarted":error}), Vec::new(), Vec::new()));
        let mut out = io::stdout().lock();
        if writeln!(out, "{header}")
            .and_then(|()| out.write_all(&stdout))
            .is_err()
            || io::stderr().lock().write_all(&stderr).is_err()
        {
            return 1;
        }
        0
    }

    fn command(&self) -> Result<Command, String> {
        #[cfg(windows)]
        if std::path::Path::new(&self.bin)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
        {
            use std::os::windows::process::CommandExt;
            let launcher = std::path::Path::new(&self.cwd).join(&self.bin);
            std::fs::metadata(launcher)
                .map_err(|e| format!("spawn {} {}", self.bin, crate::fs::error::uv_code(&e)))?;
            // Run this exact batch file, even when <bin>.exe exists. Expand each quoted argument
            // once as data (a literal %NAME% survives); delayed ! expansion is disabled.
            let mut cmd =
                Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
            let mut line = String::from(r#"/d /v:off /s /c ""%MOMO_BENCH_BIN%" bench"#);
            cmd.env("MOMO_BENCH_BIN", &self.bin);
            for (i, arg) in self.args.iter().enumerate() {
                if arg.contains(['\r', '\n', '\0']) {
                    return Err(
                        "A Windows batch launcher cannot pass this benchmark argument".into(),
                    );
                }
                let key = format!("MOMO_BENCH_ARG_{i}");
                cmd.env(&key, arg.replace('"', "\"\""));
                line.push_str(&format!(r#" "%{key}%""#));
            }
            line.push('"');
            cmd.raw_arg(line);
            return Ok(cmd);
        }
        let mut cmd = Command::new(&self.bin);
        cmd.arg("bench").args(&self.args);
        Ok(cmd)
    }

    fn capture(
        &self,
        events: Sender<Event>,
        received: Receiver<Event>,
    ) -> Result<(Value, Vec<u8>, Vec<u8>), String> {
        let until = deadline(self.deadline_ms);
        let mut cmd = self.command()?;
        cmd.current_dir(&self.cwd)
            .env_remove(SPEC_ENV)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut held = spawn_held(
            cmd,
            &self.bin,
            #[cfg(windows)]
            crate::sys::ProcessTree::of,
        )?;
        let capture = Arc::new(Mutex::new(Output::default()));
        drain(
            held.child.stdout.take().expect("piped stdout"),
            false,
            capture.clone(),
            events.clone(),
        );
        drain(
            held.child.stderr.take().expect("piped stderr"),
            true,
            capture.clone(),
            events.clone(),
        );
        let end = wait(held, events, received, Some(until), 2);
        let output = std::mem::take(&mut *capture.relock());
        let header = if output.overflow {
            json!({"error":"Benchmark output exceeded 8 MiB"})
        } else if end.timed_out {
            json!({"error":"Benchmark timed out after 15 minutes"})
        } else if end.stopped {
            json!({"error":"Benchmark cancelled"})
        } else {
            json!({"exitCode":end.status.and_then(|status| status.code())})
        };
        Ok((header, output.stdout, output.stderr))
    }
}

#[derive(Default)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    overflow: bool,
}

impl Output {
    fn append(&mut self, chunk: &[u8], stderr: bool, limit: usize) -> bool {
        let remaining = limit - self.stdout.len() - self.stderr.len();
        let stream = if stderr {
            &mut self.stderr
        } else {
            &mut self.stdout
        };
        stream.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
        self.overflow |= chunk.len() > remaining;
        !self.overflow
    }
}

fn drain(
    mut pipe: impl Read + Send + 'static,
    stderr: bool,
    output: Arc<Mutex<Output>>,
    events: Sender<Event>,
) {
    thread::spawn(move || {
        let mut chunk = [0; 16 * 1024];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    if !output.relock().append(&chunk[..n], stderr, OUTPUT_LIMIT) {
                        let _ = events.send(Event::Stop);
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = events.send(Event::StreamClosed);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_streams_share_one_byte_budget_and_stop_only_on_overflow() {
        let mut output = Output::default();
        assert!(output.append(b"out", false, 5));
        assert!(output.append(b"er", true, 5));
        assert!(!output.append(b"r", true, 5));
        assert_eq!(output.stdout, b"out");
        assert_eq!(output.stderr, b"er");
    }
}
