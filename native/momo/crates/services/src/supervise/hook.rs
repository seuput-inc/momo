//! A hook's output is data, never supervisor protocol. Both descriptors write to the same stream.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufWriter, Read, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{Event, Held, NOT_STARTED, SPEC_ENV, spawn_held, wait_with_admission};

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    Setup,
    WorkerSetup,
    PreMerge,
    PostMerge,
    Archive,
}

/// Only a worker, whose first turn waits asynchronously, can wait out other
/// builds. The admission CLI holds a shared lock until it can start the install.
/// Output from the repository script never controls the deadline.
pub(super) struct Admission {
    file: File,
    path: PathBuf,
    last: Instant,
    remaining: Duration,
    waiting: bool,
}

impl Admission {
    fn new(log: &Path) -> io::Result<Self> {
        let path = log.with_extension(format!(
            "{:016x}.wait",
            RandomState::new().hash_one(std::process::id())
        ));
        Ok(Self {
            file: File::create_new(&path)?,
            path,
            last: Instant::now(),
            // A cold build ahead of setup kept the write volume for over
            // twelve minutes. Bound even a stuck queue, separately from execution.
            remaining: Duration::from_secs(30 * 60),
            waiting: false,
        })
    }

    pub(super) fn poll_after(&self) -> Duration {
        let poll = Duration::from_millis(250);
        if self.waiting {
            poll.min(self.remaining)
        } else {
            poll
        }
    }

    pub(super) fn refresh(&mut self) {
        self.waiting = match self.file.try_lock() {
            Ok(()) => {
                let _ = self.file.unlock();
                false
            }
            Err(fs::TryLockError::WouldBlock) => true,
            Err(_) => false,
        };
    }

    pub(super) fn deadline(&mut self, now: Instant, at: Instant) -> Instant {
        let elapsed = now.duration_since(self.last);
        self.last = now;
        let was_waiting = self.waiting;
        self.refresh();
        if !self.waiting && !was_waiting {
            return at;
        }
        // Include the last interval up to release so polling never eats into
        // the install budget. A still-locked queue expires on its own clock.
        let credit = elapsed.min(self.remaining);
        self.remaining -= credit;
        if self.waiting && self.remaining.is_zero() {
            now
        } else {
            at + credit
        }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Hook {
    kind: Kind,
    primary: PathBuf,
    worktree: PathBuf,
    from_primary: bool,
    log_dir: PathBuf,
    deadline_ms: u64,
    /// An optional content pin (main sends none since the setup approval was removed on 6 Dec 2026): the script is
    /// hashed again right before it starts and does not run when it differs.
    #[serde(default)]
    sha256: Option<String>,
}

struct Captured {
    held: Held,
    #[cfg(windows)]
    reader: io::PipeReader,
    #[cfg(unix)]
    reader: UnixStream,
    #[cfg(unix)]
    writer: UnixStream,
}

impl Hook {
    pub(super) fn run(self, events: mpsc::Sender<Event>, received: mpsc::Receiver<Event>) -> i32 {
        // Main starts the clock before spawning the supervisor. Use a monotonic clock after this handoff.
        let deadline = super::deadline(self.deadline_ms);
        let name = match self.kind {
            Kind::Setup | Kind::WorkerSetup => "setup",
            Kind::PreMerge => "pre-merge",
            Kind::PostMerge => "post-merge",
            Kind::Archive => "archive",
        };
        let log = self.log_dir.join(format!("momo-worktree-{name}.log"));
        let output = Output::new(&log);
        let worker = matches!(self.kind, Kind::WorkerSetup);
        let mut admission = worker.then(|| Admission::new(&log).ok()).flatten();
        let (code, timed_out, mut output) = match self.start(name, admission.as_ref()) {
            Ok(capture) => {
                let drain = thread::spawn(move || output.drain(capture.reader));
                let end = wait_with_admission(
                    capture.held,
                    events,
                    received,
                    Some(deadline),
                    0,
                    admission.as_mut(),
                );
                // A service that left the POSIX process group can still hold a writer. Drain queued bytes,
                // but do not let that descriptor hold the supervisor or the repository lock open.
                #[cfg(unix)]
                let _ = capture.writer.shutdown(std::net::Shutdown::Write);
                (
                    end.supervisor_code(),
                    end.timed_out,
                    drain.join().expect("hook output reader panicked"),
                )
            }
            Err(message) => {
                let mut output = output;
                output.push(&message);
                output.push("\n");
                (NOT_STARTED, false, output)
            }
        };
        if worker && (timed_out || code != 0) {
            let phase = if admission.as_ref().is_some_and(|a| a.waiting) {
                "waiting for heavy admission"
            } else {
                "running setup"
            };
            let exit = if timed_out {
                "null".to_owned()
            } else {
                code.to_string()
            };
            output.push(&format!(
                "\nmomo: {phase}, timedOut={timed_out}, exitCode={exit}\n"
            ));
        }
        // A JavaScript slice can start with an unpaired surrogate, so send UTF-16 units, not a Rust string.
        let tail = output.finish(&log);
        let mut answer = [0; 1 + 2 * TAIL_UNITS];
        answer[0] = u8::from(timed_out);
        let bytes = 1 + tail.len() * 2;
        for (pair, unit) in answer[1..bytes].as_chunks_mut::<2>().0.iter_mut().zip(tail) {
            *pair = unit.to_le_bytes();
        }
        let mut stdout = io::stdout().lock();
        let _ = stdout
            .write_all(&answer[..bytes])
            .and_then(|()| stdout.flush());
        code
    }

    fn start(&self, name: &str, admission: Option<&Admission>) -> Result<Captured, String> {
        let root = if self.from_primary {
            &self.primary
        } else {
            &self.worktree
        };
        let ext = if cfg!(windows) { ".cmd" } else { "" };
        let script = root.join(".momo").join(format!("worktree-{name}{ext}"));
        // A pinned hook runs only while its file still holds exactly the bytes that were hashed: read once and checked
        // here. On POSIX the shell gets those very bytes as its command
        // (`sh -c <bytes> <script>`, so `$0` still names the script and `dirname "$0"` still finds the checkout), so a
        // file replaced after the check is never what runs. On Windows cmd.exe runs the file itself under its own name,
        // because a batch file finds its neighbours through its own name (`%~dp0`, `%~dpn0.txt`) and a copy under
        // another name broke them (the W01 review's blocker 4); a same-user process that rewrites the file in the
        // moment between this check and cmd.exe's read is outside the boundary (control-tools, W01 › The boundary).
        let approved = match &self.sha256 {
            None => None,
            Some(approved) => {
                let bytes = fs::read(&script).map_err(|error| error.to_string())?;
                if crate::git::seed::content_sha(&bytes) != *approved {
                    return Err(format!(
                        "{} changed after it was checked; it was not run.",
                        script.display()
                    ));
                }
                // A NUL is never in a script the person was shown (`git/seed.rs` offers none for a yes).
                if bytes.contains(&0) {
                    return Err(format!(
                        "{} is not a text script; it was not run.",
                        script.display()
                    ));
                }
                Some(bytes)
            }
        };
        #[cfg(unix)]
        let (mut command, program) = {
            let mut command = Command::new("/bin/sh");
            match approved {
                Some(bytes) => {
                    use std::os::unix::ffi::OsStringExt;
                    command
                        .arg("-c")
                        .arg(std::ffi::OsString::from_vec(bytes))
                        .arg(&script);
                }
                None => {
                    command.arg(&script);
                }
            }
            (command, "/bin/sh")
        };
        #[cfg(windows)]
        drop(approved);
        #[cfg(windows)]
        let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_owned());
        #[cfg(windows)]
        let (mut command, program) = {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new(&shell);
            // Expand the path once as data, including literal % and ! in the checkout name.
            command.env("MOMO_HOOK_SCRIPT", &script);
            command.raw_arg(r#"/d /v:off /s /c ""%MOMO_HOOK_SCRIPT%"""#);
            (command, shell.as_str())
        };
        #[cfg(unix)]
        let (reader, seal) = UnixStream::pair().map_err(|error| error.to_string())?;
        #[cfg(unix)]
        let writer =
            std::os::fd::OwnedFd::from(seal.try_clone().map_err(|error| error.to_string())?);
        #[cfg(windows)]
        let (reader, writer) = io::pipe().map_err(|error| error.to_string())?;
        command.env_remove("MOMO_SETUP_ADMISSION");
        if let Some(admission) = admission {
            command.env("MOMO_SETUP_ADMISSION", &admission.path);
        }
        command
            .env_remove(SPEC_ENV)
            .env("MOMO_ROOT_PATH", &self.primary)
            .env("MOMO_WORKTREE_PATH", &self.worktree)
            .env("MOMO_HOOK", name)
            .stdin(Stdio::null())
            .stderr(writer.try_clone().map_err(|error| error.to_string())?)
            .stdout(writer);
        let held = spawn_held(
            command,
            program,
            #[cfg(windows)]
            crate::sys::ProcessTree::of,
        )?;
        Ok(Captured {
            held,
            reader,
            #[cfg(unix)]
            writer: seal,
        })
    }
}

const TAIL_UNITS: usize = 4096;

struct Output {
    staged: Option<(PathBuf, BufWriter<File>)>,
    tail: VecDeque<u16>,
}

impl Output {
    fn new(log: &Path) -> Self {
        // One hook per supervisor. Never open a repo-supplied log (or an existing stage) for writing.
        let suffix = RandomState::new().hash_one(std::process::id());
        let temp = log.with_extension(format!("{suffix:016x}.tmp"));
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let staged = options
            .open(&temp)
            .ok()
            .map(|file| (temp, BufWriter::new(file)));
        Self {
            staged,
            tail: VecDeque::with_capacity(TAIL_UNITS),
        }
    }

    fn push(&mut self, text: &str) {
        if let Some((_, file)) = &mut self.staged
            && file.write_all(text.as_bytes()).is_err()
            && let Some((path, file)) = self.staged.take()
        {
            drop(file);
            let _ = fs::remove_file(path);
        }
        for unit in text.encode_utf16() {
            if self.tail.len() == TAIL_UNITS {
                self.tail.pop_front();
            }
            self.tail.push_back(unit);
        }
    }

    fn drain(mut self, mut reader: impl Read) -> Self {
        let mut buffer = [0; 16 * 1024];
        let mut pending = 0;
        loop {
            let n = match reader.read(&mut buffer[pending..]) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Ok(n) => n,
                Err(_) => 0,
            };
            let used = pending + n;
            let mut consumed = 0;
            for chunk in buffer[..used].utf8_chunks() {
                self.push(chunk.valid());
                consumed += chunk.valid().len();
                let bad = chunk.invalid();
                if !bad.is_empty() {
                    if n != 0
                        && consumed + bad.len() == used
                        && std::str::from_utf8(bad).is_err_and(|error| error.error_len().is_none())
                    {
                        break;
                    }
                    self.push("\u{fffd}");
                    consumed += bad.len();
                }
            }
            if n == 0 {
                return self;
            }
            pending = used - consumed;
            buffer.copy_within(consumed..used, 0);
        }
    }

    fn finish(self, log: &Path) -> VecDeque<u16> {
        if let Some((path, mut file)) = self.staged {
            let flushed = file.flush();
            drop(file);
            if flushed.and_then(|()| fs::rename(&path, log)).is_err() {
                let _ = fs::remove_file(path);
            }
        }
        self.tail
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admission_timeout_never_spends_the_install_budget() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Admission::new(&dir.path().join("setup.log")).unwrap();
        let cli = File::open(&queue.path).unwrap();
        cli.lock_shared().unwrap();
        let limit = queue.last + Duration::from_secs(1800);
        let run = Duration::from_secs(120);
        let before = limit - Duration::from_millis(50);
        let at = queue.deadline(before, queue.last + run);
        assert_eq!(at, before + run);
        assert_eq!(queue.poll_after(), Duration::from_millis(50));
        assert_eq!(queue.deadline(limit, at), limit);
        assert!(queue.waiting);
    }

    #[test]
    fn immediate_failure_after_admission_is_an_install_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut queue = Admission::new(&dir.path().join("setup.log")).unwrap();
        let cli = File::open(&queue.path).unwrap();
        cli.lock_shared().unwrap();
        let now = Instant::now();
        let at = queue.deadline(now, now + Duration::from_secs(120));
        assert!(queue.waiting);
        drop(cli);
        let (command, program) = super::super::shell_command("exit 7", &[]);
        let held = spawn_held(
            command,
            &program,
            #[cfg(windows)]
            crate::sys::ProcessTree::of,
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        let end = wait_with_admission(held, tx, rx, Some(at), 0, Some(&mut queue));
        assert_eq!(end.supervisor_code(), 7);
        assert!(!queue.waiting);
    }

    #[test]
    fn worker_admission_is_bounded_and_releases_on_cli_exit() {
        let dir = tempfile::tempdir().unwrap();
        let mut admission = Admission::new(&dir.path().join("setup.log")).unwrap();
        let path = admission.path.clone();
        let start = admission.last;
        let at = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(admission.deadline(at(1), at(121)), at(121));
        let cli = File::open(&path).unwrap();
        cli.lock_shared().unwrap();
        let deadline = admission.deadline(at(751), at(121));
        assert_eq!(deadline, at(871));
        drop(cli);
        let granted = at(751) + Duration::from_millis(200);
        let deadline = admission.deadline(granted, deadline);
        assert_eq!(deadline, granted + Duration::from_secs(120));
        assert_eq!(admission.deadline(at(752), deadline), deadline);
        drop(admission);
        assert!(!path.exists());
    }

    #[test]
    fn every_split_decodes_as_one_buffer_including_an_incomplete_last_character() {
        let bytes = b"a\xf0\x9f\x98\x80\xfe\xe2\x82z\xf0\x9f";
        let expected: VecDeque<_> = String::from_utf8_lossy(bytes).encode_utf16().collect();
        for split in 0..=bytes.len() {
            let output = Output {
                staged: None,
                tail: VecDeque::new(),
            };
            let reader = (&bytes[..split]).chain(&bytes[split..]);
            assert_eq!(output.drain(reader).tail, expected, "split {split}");
        }
    }
}
