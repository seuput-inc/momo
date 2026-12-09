//! `momo terminal list|read|wait` (item 184 Wave 1B): this computer's side-panel terminals of the sessions agents may
//! see, read only. Main lists them (`Ask::Terminals`: its owners, never a hidden session's, the quick terminal no
//! session keeps, or a paired device's) with each one's stream offset and, when asked from an offset, its output from
//! there as the core's scrollback keeps it. What a read returns is decided here: a cursor is the stream offset (UTF-16
//! units, the same numbers the terminal viewers use), so a read from the `nextCursor` of the one before continues
//! with nothing twice; a cursor older than the kept scrollback says `rolledOver`.

use serde::Deserialize;
use serde_json::{Value, json};

use super::router::Failure;

/// Lines a read returns unless `lines` says otherwise.
pub const DEFAULT_LINES: usize = 200;
/// The most lines one read returns (the host tool's ceiling).
pub const MAX_LINES: usize = 2_000;
/// How far back a read without a cursor asks for, in UTF-16 units: enough for the default lines of a busy log.
pub const TAIL_WINDOW: u64 = 256 * 1024;

/// One terminal as main lists it.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// The worker's id: stable while the terminal is open, also across a restart of its shell.
    pub terminal: String,
    /// The tab (session) it belongs to.
    pub tab: String,
    #[serde(default)]
    pub session_title: String,
    /// The name a person gave it, else none.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub shell: Option<String>,
    pub exited: bool,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    /// Where its stream ends now.
    pub offset: u64,
    /// The stream from the offset asked for (or the oldest kept unit) to `offset`; empty when none was asked.
    #[serde(default)]
    pub output: String,
    /// The offset asked for is older than the kept scrollback.
    #[serde(default)]
    pub gap: bool,
    /// Which run of its shell this is, as the worker says (it stays after the shell exits; a restart makes a new
    /// one).
    #[serde(default)]
    pub incarnation: Option<String>,
}

/// Main's answer: the rows, and the stock worker's name, whose PTY registry knows each terminal's incarnation.
#[derive(Debug, Default, Deserialize)]
pub struct Listed {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub terminals: Vec<Row>,
}

fn failure(code: &'static str, message: impl Into<String>) -> Failure {
    Failure {
        code,
        message: message.into(),
    }
}

impl Row {
    /// `running`, `exited` (the process ended, with its code when known) or `failed` (it never started).
    pub fn status(&self) -> &'static str {
        if self.error.as_deref().is_some_and(|error| !error.is_empty()) {
            "failed"
        } else if self.exited {
            "exited"
        } else {
            "running"
        }
    }

    /// Which run of its shell this is: the worker's word, else the PTY registry's while the shell runs.
    pub fn incarnation_of(&self, host: Option<&str>) -> Option<String> {
        self.incarnation
            .clone()
            .filter(|incarnation| !incarnation.is_empty())
            .or_else(|| {
                host.and_then(|host| {
                    crate::stock::pty_registry::list(host)
                        .into_iter()
                        .find(|pty| pty.id == self.terminal)
                })
                .map(|pty| pty.incarnation)
            })
    }

    fn facts(&self, host: Option<&str>) -> Value {
        json!({
            "id": self.terminal,
            "incarnation": self.incarnation_of(host),
            "session": self.tab,
            "sessionTitle": self.session_title,
            "name": self.name,
            "shell": self.shell,
            "status": self.status(),
            "exitCode": self.exit_code,
            "error": self.error,
            "cursor": self.offset,
        })
    }
}

impl Listed {
    pub fn parse(text: &str) -> Result<Listed, Failure> {
        serde_json::from_str(text).map_err(|error| {
            failure(
                "unavailable",
                format!("Momo answered something other than a terminal list: {error}"),
            )
        })
    }

    /// `terminal list`.
    pub fn list(&self) -> Value {
        json!({
            "terminals": self
                .terminals
                .iter()
                .map(|row| row.facts(self.host.as_deref()))
                .collect::<Vec<_>>(),
        })
    }

    /// The terminal `selector` names: its id, or a start of it only one terminal has.
    pub fn find(&self, selector: &str) -> Result<&Row, Failure> {
        if let Some(row) = self.terminals.iter().find(|row| row.terminal == selector) {
            return Ok(row);
        }
        let matching: Vec<&Row> = self
            .terminals
            .iter()
            .filter(|row| !selector.is_empty() && row.terminal.starts_with(selector))
            .collect();
        match matching.as_slice() {
            [row] => Ok(row),
            [] => Err(failure(
                "terminal_not_found",
                format!(
                    "No terminal \"{selector}\" of a session agents may see is open on this computer"
                ),
            )),
            _ => Err(failure(
                "ambiguous_selector",
                format!(
                    "\"{selector}\" starts {} terminals' ids: give more of it",
                    matching.len()
                ),
            )),
        }
    }
}

fn len16(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

/// One line as a person sees it: its VT sequences gone, and what a carriage return wrote over left out.
fn shown(line: &str) -> String {
    let clean = crate::sidecar::strip_vt_control_characters(line);
    let line = clean.trim_end_matches('\n').trim_end_matches('\r');
    match line.rfind('\r') {
        Some(at) => line[at + 1..].to_owned(),
        None => line.to_owned(),
    }
}

/// `terminal read`: `row` holds the output asked for; `cursor` the offset the caller gave (none: the newest lines).
pub fn read(row: &Row, host: Option<&str>, cursor: Option<u64>, lines: usize) -> Value {
    let start = row.offset.saturating_sub(len16(&row.output));
    // The pieces of the stream, each line with its newline.
    let pieces: Vec<&str> = row.output.split_inclusive('\n').collect();
    let (taken, skipped_head, truncated) = match cursor {
        // From the cursor on: the first `lines` lines, and more to read when there are.
        Some(_) => {
            let count = pieces.len().min(lines);
            (&pieces[..count], 0, pieces.len() > count)
        }
        // The newest `lines` lines; the cursor after them is the stream's end.
        None => {
            let from = pieces.len().saturating_sub(lines);
            (&pieces[from..], from, false)
        }
    };
    let consumed: u64 = taken.iter().map(|piece| len16(piece)).sum();
    let skipped: u64 = pieces[..skipped_head]
        .iter()
        .map(|piece| len16(piece))
        .sum();
    let next = match cursor {
        Some(_) => start + consumed,
        None => row.offset,
    };
    let partial = taken.last().is_some_and(|piece| !piece.ends_with('\n'));
    let mut doc = row.facts(host);
    let facts = doc.as_object_mut().expect("an object");
    facts.remove("cursor");
    facts.insert("source".into(), "terminal".into());
    facts.insert("from".into(), json!(start + skipped));
    facts.insert(
        "lines".into(),
        json!(taken.iter().map(|piece| shown(piece)).collect::<Vec<_>>()),
    );
    facts.insert("nextCursor".into(), json!(next));
    facts.insert("truncated".into(), json!(truncated));
    facts.insert(
        "rolledOver".into(),
        json!(cursor.is_some_and(|cursor| row.gap || cursor > row.offset)),
    );
    facts.insert("partialLine".into(), json!(partial));
    doc
}

/// `terminal wait` once the terminal ended: how.
pub fn ended(row: &Row, host: Option<&str>) -> Value {
    let mut doc = row.facts(host);
    let facts = doc.as_object_mut().expect("an object");
    facts.insert("matched".into(), "exit".into());
    doc
}

/// A read or wait bound to one run of a terminal's shell (`incarnation`) refuses another: the shell restarted since,
/// and the new one's output or exit is not the one asked about.
pub fn same_shell(row: &Row, host: Option<&str>, bound: Option<&str>) -> Result<(), Failure> {
    let Some(bound) = bound else {
        return Ok(());
    };
    // A run nobody can name now (no worker word, no registry entry) is not shown to be another.
    let Some(now) = row.incarnation_of(host) else {
        return Ok(());
    };
    if now == bound {
        return Ok(());
    }
    Err(failure(
        "terminal_restarted",
        format!(
            "Terminal {} restarted its shell (incarnation {bound} is now {}): what it shows or how it ends is the new shell's, not the one asked about. List it again to follow the new one",
            row.terminal, now
        ),
    ))
}

/// `terminal wait` on a terminal whose shell never started: no exit to report.
pub fn failed(row: &Row) -> Failure {
    failure(
        "terminal_failed",
        format!(
            "Terminal {} never started its shell, so it has no exit: {}",
            row.terminal,
            row.error.as_deref().unwrap_or("it failed to launch")
        ),
    )
}

/// A terminal that is no longer listed while a wait or read held it: closed, or its tab released.
pub fn closed(terminal: &str) -> Failure {
    failure(
        "terminal_closed",
        format!(
            "Terminal {terminal} was closed (or its session's tab was) before it exited: no exit code to report"
        ),
    )
}

/// The cursor for the stream position `from` the caller gave.
pub fn cursor_of(raw: Option<&str>) -> Result<Option<u64>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    match super::frame::number_of(raw) {
        Some(value) if value.is_finite() && value >= 0.0 && value.fract() == 0.0 => {
            Ok(Some(value as u64))
        }
        _ => Err(failure(
            "bad_request",
            "cursor must be a whole number a read returned (nextCursor)",
        )),
    }
}

/// Lines a read may return.
pub fn lines_of(raw: Option<&str>) -> Result<usize, Failure> {
    let Some(raw) = raw else {
        return Ok(DEFAULT_LINES);
    };
    match super::frame::number_of(raw) {
        Some(value) if value.fract() == 0.0 && (1.0..=MAX_LINES as f64).contains(&value) => {
            Ok(value as usize)
        }
        _ => Err(failure(
            "bad_request",
            format!("lines must be a whole number from 1 to {MAX_LINES}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(offset: u64, output: &str) -> Row {
        Row {
            terminal: "abcd-1".into(),
            tab: "t1".into(),
            session_title: "build".into(),
            name: None,
            shell: Some("pwsh".into()),
            exited: false,
            exit_code: None,
            error: None,
            offset,
            output: output.into(),
            gap: false,
            incarnation: None,
        }
    }

    #[test]
    fn consecutive_reads_from_next_cursor_return_every_line_once() {
        let stream = "one\ntwo\nthree\nfour\nfive";
        let end = len16(stream);
        let mut cursor = 0;
        let mut seen = Vec::new();
        for _ in 0..4 {
            let output = &stream[cursor as usize..];
            let page = read(&row(end, output), None, Some(cursor), 2);
            for line in page["lines"].as_array().unwrap() {
                seen.push(line.as_str().unwrap().trim_end().to_owned());
            }
            cursor = page["nextCursor"].as_u64().unwrap();
            if !page["truncated"].as_bool().unwrap() {
                assert!(page["partialLine"].as_bool().unwrap());
                break;
            }
        }
        assert_eq!(seen, ["one", "two", "three", "four", "five"]);
        assert_eq!(cursor, end);
        // Nothing new: an empty read that keeps the cursor.
        let page = read(&row(end, ""), None, Some(end), 2);
        assert_eq!(page["lines"], json!([]));
        assert_eq!(page["nextCursor"], json!(end));
    }

    #[test]
    fn a_tail_read_returns_the_newest_lines_and_the_end_as_its_cursor() {
        let page = read(&row(100, "a\nb\nc\n"), None, None, 2);
        assert_eq!(page["lines"], json!(["b", "c"]));
        assert_eq!(page["nextCursor"], json!(100));
        assert_eq!(page["from"], json!(96));
        assert_eq!(page["source"], json!("terminal"));
        assert_eq!(page["rolledOver"], json!(false));
    }

    #[test]
    fn a_cursor_behind_the_kept_scrollback_rolls_over() {
        let mut behind = row(50, "kept\n");
        behind.gap = true;
        let page = read(&behind, None, Some(3), 10);
        assert_eq!(page["rolledOver"], json!(true));
        assert_eq!(page["from"], json!(45));
        assert_eq!(page["nextCursor"], json!(50));
    }

    #[test]
    fn colours_and_overwritten_progress_are_shown_as_a_person_sees_them() {
        let page = read(
            &row(40, "\u{1b}[31mred\u{1b}[0m\n10%\r50%\r100%\r\n"),
            None,
            Some(0),
            10,
        );
        assert_eq!(page["lines"], json!(["red", "100%"]));
    }

    #[test]
    fn the_cursor_counts_utf16_units_as_the_viewers_do() {
        let stream = "😀a\nb\n";
        let page = read(&row(len16(stream), stream), None, Some(0), 1);
        assert_eq!(page["lines"], json!(["😀a"]));
        assert_eq!(page["nextCursor"], json!(4));
    }

    #[test]
    fn exit_failure_and_running_are_told_apart() {
        let mut ended_row = row(0, "");
        assert_eq!(ended_row.status(), "running");
        ended_row.exited = true;
        ended_row.exit_code = Some(3);
        assert_eq!(ended(&ended_row, None)["status"], json!("exited"));
        assert_eq!(ended(&ended_row, None)["exitCode"], json!(3));
        ended_row.error = Some("spawn failed".into());
        assert_eq!(ended_row.status(), "failed");
        assert_eq!(closed("abcd").code, "terminal_closed");
    }

    #[test]
    fn a_selector_is_an_id_or_a_start_only_one_has() {
        let listed = Listed {
            host: None,
            terminals: vec![row(0, ""), {
                let mut other = row(0, "");
                other.terminal = "abcd-2".into();
                other
            }],
        };
        assert_eq!(listed.find("abcd-2").unwrap().terminal, "abcd-2");
        assert_eq!(listed.find("abcd").unwrap_err().code, "ambiguous_selector");
        assert_eq!(listed.find("zz").unwrap_err().code, "terminal_not_found");
        assert_eq!(listed.find("").unwrap_err().code, "terminal_not_found");
    }

    #[test]
    fn cursors_and_line_counts_are_checked() {
        assert_eq!(cursor_of(Some("12")).unwrap(), Some(12));
        assert_eq!(cursor_of(None).unwrap(), None);
        assert!(cursor_of(Some("-1")).is_err());
        assert!(cursor_of(Some("1.5")).is_err());
        assert!(cursor_of(Some("\"3\"")).is_err());
        assert_eq!(lines_of(None).unwrap(), DEFAULT_LINES);
        assert!(lines_of(Some("0")).is_err());
        assert!(lines_of(Some("2001")).is_err());
    }
}
