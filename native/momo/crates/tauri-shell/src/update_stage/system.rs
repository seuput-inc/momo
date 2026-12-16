use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

// The former execFile runner limited each pipe to 16 MiB, including tools whose output is ignored.
const MAX: u64 = 16 * 1024 * 1024;
/// How much of a failed tool's stderr goes into its failure: hdiutil's, ditto's or codesign's reason fits, and a log
/// line stays bounded whatever the tool printed.
const STDERR_KEPT: usize = 1024;

fn drain(stream: impl Read, mut dest: impl Write, child: &Mutex<Child>) -> bool {
    if io::copy(&mut stream.take(MAX + 1), &mut dest).is_ok_and(|n| n <= MAX) {
        return true;
    }
    let _ = child.lock().expect("update tool").kill();
    false
}

/// Keeps the first `STDERR_KEPT` bytes written to it and notes whether more came.
#[derive(Default)]
struct Head {
    kept: Vec<u8>,
    cut: bool,
}

impl Write for Head {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = STDERR_KEPT.saturating_sub(self.kept.len());
        self.kept.extend_from_slice(&buf[..buf.len().min(room)]);
        self.cut |= buf.len() > room;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Head {
    /// Why a tool failed: the start of its stderr, trimmed, then how it ended (`exit status: 1`, a signal).
    fn reason(&self, ended: &str) -> String {
        let text = String::from_utf8_lossy(&self.kept);
        // A cut can split the last character; its replacement mark is no part of the tool's message.
        let text = if self.cut {
            text.trim_end_matches('\u{fffd}')
        } else {
            &text
        }
        .trim();
        let more = if self.cut { "…" } else { "" };
        if text.is_empty() {
            ended.to_string()
        } else {
            format!("{text}{more} ({ended})")
        }
    }
}

/// Runs `tool` with no input. Its trimmed stdout when it exits 0 (only `sw_vers` and `plutil` are read; the others
/// answer an empty string), otherwise why it failed, with the start of its stderr.
pub(super) fn run(tool: &str, args: &[&OsStr]) -> Result<String, String> {
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start: {e}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let child = Mutex::new(child);
    let mut text = Vec::new();
    let mut errors = Head::default();
    let ok = std::thread::scope(|s| {
        let reader = s.spawn(|| drain(stderr, &mut errors, &child));
        let output = if matches!(tool, "/usr/bin/sw_vers" | "/usr/bin/plutil") {
            drain(stdout, &mut text, &child)
        } else {
            drain(stdout, io::sink(), &child)
        };
        reader.join().expect("update tool stderr reader") && output
    });
    let status = child
        .into_inner()
        .expect("update tool")
        .wait()
        .map_err(|e| format!("could not wait: {e}"))?;
    if !ok {
        return Err(errors.reason("output over 16 MiB"));
    }
    if !status.success() {
        return Err(errors.reason(&status.to_string()));
    }
    let mut text = String::from_utf8(text)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let whitespace = |c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}';
    text.truncate(text.trim_end_matches(whitespace).len());
    let start = text.len() - text.trim_start_matches(whitespace).len();
    text.drain(..start);
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_the_trimmed_start_of_stderr_and_how_the_tool_ended() {
        let mut head = Head::default();
        head.write_all(b"\n  hdiutil: attach failed - Resource busy\n\n")
            .unwrap();
        assert_eq!(
            head.reason("exit status: 1"),
            "hdiutil: attach failed - Resource busy (exit status: 1)"
        );
        assert_eq!(Head::default().reason("exit status: 1"), "exit status: 1");
        let mut blank = Head::default();
        blank.write_all(b" \n\t").unwrap();
        assert_eq!(blank.reason("signal: 9 (SIGKILL)"), "signal: 9 (SIGKILL)");
    }

    #[test]
    fn a_failure_keeps_at_most_a_bounded_head_of_stderr() {
        let mut head = Head::default();
        head.write_all(b"busy ").unwrap();
        // 5 + 2 × 509 bytes leave room for half of the next "é".
        for _ in 0..4096 {
            head.write_all("é".as_bytes()).unwrap();
        }
        assert_eq!(head.kept.len(), STDERR_KEPT);
        let reason = head.reason("exit status: 1");
        assert!(reason.starts_with("busy éé"), "{reason}");
        assert!(reason.ends_with("… (exit status: 1)"), "{reason}");
        assert!(!reason.contains('\u{fffd}'), "{reason}");
        assert!(reason.len() <= STDERR_KEPT + "… (exit status: 1)".len());
    }

    #[cfg(unix)]
    #[test]
    fn run_reports_a_failed_tools_stderr_and_exit_and_reads_nothing_on_success() {
        let script = |s: &str| run("/bin/sh", &["-c".as_ref(), s.as_ref()]);
        assert_eq!(
            script("echo out; echo '  hdiutil: attach failed - Resource busy  ' >&2; exit 16"),
            Err("hdiutil: attach failed - Resource busy (exit status: 16)".to_string())
        );
        assert_eq!(script("exit 3"), Err("exit status: 3".to_string()));
        // Only sw_vers and plutil answer their stdout; stderr of a tool that succeeds is no failure.
        assert_eq!(script("echo out; echo note >&2"), Ok(String::new()));
        let missing = run("/nonexistent/momo-update-tool", &[]).unwrap_err();
        assert!(missing.starts_with("could not start: "), "{missing}");
    }
}
