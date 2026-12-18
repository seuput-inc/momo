//! A structured diagnostic `momo-core` writes on its stderr: one line, [`MARK`] and then a JSON object whose `event`
//! names it (`panic`: [`install_panic_hook`]; `hub.slow`: `hub.rs`). The core's stderr is its owner's (`owner.rs`'s
//! `core.stderr`); the Tauri shell links this file (`tauri-shell/src/core_stderr.rs`) and logs such a line as
//! `core.<event>` in `tauri-shell.jsonl` with the core's generation, any other line as `core.stderr`. Only std and
//! serde_json, so the shell can link it by `#[path]` without the rest of this crate.

use serde_json::{Map, Value, json};

/// What starts a structured line. No plain diagnostic starts so (those start `momo-core:` or a subsystem's name).
pub const MARK: &str = "momo-event ";

/// The longest backtrace a panic line carries, in bytes; the rest is cut (the shell keeps a structured line whole).
pub const MAX_BACKTRACE_BYTES: usize = 16 * 1024;

/// The line for `event` with `fields` (an object; any other value is kept as `value`). One line: JSON escapes every
/// line break inside a string.
pub fn line(event: &str, fields: Value) -> String {
    let mut object = Map::new();
    object.insert("event".into(), Value::from(event));
    match fields {
        Value::Object(map) => object.extend(map.into_iter().filter(|(key, _)| key != "event")),
        Value::Null => {}
        other => {
            object.insert("value".into(), other);
        }
    }
    format!("{MARK}{}", Value::Object(object))
}

/// Writes `event` on stderr as one line, in one write. A stderr nobody reads, or none, loses it; it never fails.
pub fn write(event: &str, fields: Value) {
    use std::io::Write as _;
    let mut text = line(event, fields);
    text.push('\n');
    let _ = std::io::stderr().lock().write_all(text.as_bytes());
}

/// A structured line's event and its fields; None for a plain line.
pub fn parse(line: &str) -> Option<(String, Map<String, Value>)> {
    let Value::Object(mut object) = serde_json::from_str(line.strip_prefix(MARK)?).ok()? else {
        return None;
    };
    let Some(Value::String(event)) = object.remove("event") else {
        return None;
    };
    Some((event, object))
}

/// `text` cut to at most `max` bytes, never inside a character.
pub fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The same credential mask runs before the panic goes to stderr and when the
/// shell captures plain diagnostics. Suppress whole lines carrying session
/// proofs, authorization headers or private addresses, even when truncated.
pub fn scrub(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if [
        "momo_session_lease",
        "momo_bot_restart",
        "authorization",
        "cookie:",
        "bearer ",
        "-----begin ",
        "-----end ",
        "/users/",
        "/home/",
        "\\users\\",
        "@",
        ".ts.net",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
        || raw
            .split(|c: char| !c.is_ascii_hexdigit())
            .any(|part| part.len() >= 32)
    {
        return crate::redact::REDACTED_SECRET.to_owned();
    }
    crate::redact::secret_like(raw)
}

/// A panic's fields: the thread's name (`<unnamed>` for none) and id, where it panicked, its message and backtrace.
pub fn panic_fields(
    thread: Option<&str>,
    thread_id: &str,
    location: Option<String>,
    message: &str,
    backtrace: &str,
) -> Value {
    let cut_backtrace = cut(backtrace, MAX_BACKTRACE_BYTES);
    let trace: String = cut_backtrace.split_inclusive('\n').map(scrub).collect();
    let mut fields = json!({
        "thread": scrub(thread.unwrap_or("<unnamed>")),
        "threadId": thread_id,
        "location": location.as_deref().map(scrub),
        "message": scrub(cut(message, 4096)),
        "backtrace": trace,
    });
    if cut_backtrace.len() < backtrace.len() {
        fields["backtraceCut"] = json!(backtrace.len() - cut_backtrace.len());
    }
    fields
}

/// The fields of the panic a hook is told of, on the panicking thread: its thread, location, message and a backtrace
/// captured here whatever `RUST_BACKTRACE` says.
pub fn panic_report(info: &std::panic::PanicHookInfo<'_>) -> Value {
    let thread = std::thread::current();
    let location = info
        .location()
        .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()));
    let backtrace = std::backtrace::Backtrace::force_capture().to_string();
    panic_fields(
        thread.name(),
        &format!("{:?}", thread.id()),
        location,
        info.payload_as_str().unwrap_or("Box<dyn Any>"),
        &backtrace,
    )
}

/// Every panic of this process, on any thread, as one `panic` line ([`panic_report`]). std's default hook printed
/// several plain lines, with no backtrace unless asked, and the shell kept none of them. A panic a `catch_unwind` stops
/// (a request's handler) is written too.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| write("panic", panic_report(info))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_line_is_one_line_and_reads_back_with_its_event_and_fields() {
        let text = line(
            "panic",
            panic_fields(
                Some("momo-hub"),
                "ThreadId(7)",
                Some("crates/base/src/hub.rs:1:2".into()),
                "boom\nsecond",
                "0: a\n1: b\n",
            ),
        );
        assert!(text.starts_with(MARK));
        assert!(!text.contains('\n'), "{text}");
        let (event, fields) = parse(&text).unwrap();
        assert_eq!(event, "panic");
        assert_eq!(fields["thread"], "momo-hub");
        assert_eq!(fields["threadId"], "ThreadId(7)");
        assert_eq!(fields["location"], "crates/base/src/hub.rs:1:2");
        assert_eq!(fields["message"], "boom\nsecond");
        assert_eq!(fields["backtrace"], "0: a\n1: b\n");
        assert!(fields.get("backtraceCut").is_none());
        // An `event` among the fields never renames the line.
        let (event, fields) = parse(&line("hub.slow", json!({"event": "x", "ms": 300}))).unwrap();
        assert_eq!((event.as_str(), &fields["ms"]), ("hub.slow", &json!(300)));
        assert_eq!(parse(&line("note", json!(3))).unwrap().1["value"], 3);
    }

    #[test]
    fn credentials_in_a_panic_do_not_reach_stderr() {
        let event = panic_fields(
            None,
            "ThreadId(2)",
            None,
            "password=private-fixture",
            "0: function\n1: /Users/private-fixture/file.rs:9",
        );
        assert!(!event.to_string().contains("private-fixture"));
        assert!(event["backtrace"].as_str().unwrap().contains("function"));
    }

    #[test]
    fn plain_and_broken_lines_are_not_structured() {
        for plain in [
            "momo-core: the hub skipped a line: eof",
            "momo-event not json",
            "momo-event [1, 2]",
            r#"momo-event {"ms": 1}"#,
            r#" momo-event {"event": "panic"}"#,
        ] {
            assert!(parse(plain).is_none(), "{plain}");
        }
    }

    #[test]
    fn the_hook_reads_the_thread_location_message_and_a_backtrace_of_a_panic() {
        let (send, seen) = std::sync::mpsc::channel();
        let send = std::sync::Mutex::new(send);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = send
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send(panic_report(info));
        }));
        let panicked = std::thread::Builder::new()
            .name("stderr-event-panics".into())
            .spawn(|| std::panic::panic_any(String::from("broke 7")))
            .unwrap()
            .join();
        std::panic::set_hook(previous);
        assert!(panicked.is_err());
        // The hook is the process's: another test's panic meanwhile is skipped by its thread's name.
        let fields = seen
            .try_iter()
            .find(|fields| fields["thread"] == "stderr-event-panics")
            .expect("the panic reached the hook");
        assert_eq!(fields["message"], "broke 7");
        let location = fields["location"].as_str().unwrap();
        assert!(location.contains("stderr_event.rs:"), "{location}");
        assert!(
            fields["threadId"]
                .as_str()
                .unwrap()
                .starts_with("ThreadId(")
        );
        assert!(!fields["backtrace"].as_str().unwrap().is_empty());
    }

    #[test]
    fn an_unnamed_thread_and_a_long_backtrace_are_kept_bounded() {
        let backtrace = "é".repeat(MAX_BACKTRACE_BYTES);
        let fields = panic_fields(None, "ThreadId(2)", None, "m", &backtrace);
        assert_eq!(fields["thread"], "<unnamed>");
        assert_eq!(fields["location"], Value::Null);
        let kept = fields["backtrace"].as_str().unwrap();
        assert!(kept.len() <= MAX_BACKTRACE_BYTES && kept.len() > MAX_BACKTRACE_BYTES - 2);
        assert_eq!(fields["backtraceCut"], json!(backtrace.len() - kept.len()));
        assert_eq!(cut("abc", 2), "ab");
        assert_eq!(cut("aé", 2), "a");
    }
}
