//! `momo_session_read` with `after`: reading a session forward from a cursor, so a caller that follows a run sees
//! every message once. The answer is JSON text (the CLI renders it; an agent reads it as is).
//!
//! The cursor is `{l|s}{index}.{sig}`: `l` for an open tab's live transcript, `s` for a saved file, the index of the
//! next message to read, and a short hash of where it came from (the tab, or the saved file on its device). `0` (or
//! `start`) reads from the first message, `end` from now on. A cursor from another source (the tab closed and only its
//! saved file answers, or the reverse) restarts at the newest page with `rolledOver`; the indexes of the two do not
//! line up.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::READ_DEFAULT_MESSAGES;
use crate::agentctl::service::AgentControl;
use crate::agentctl::service::fail::{R, fail};
use crate::agentctl::service::js::{cut, len16};
use crate::agentctl::service::text::{
    READ_MAX_CHARS, render_message, response_data, transcript_page, waits,
};
use crate::agentctl::service::types::{
    AgentMessage, ControlTab, ReadArgs, StoredSession, TabStatus,
};
use crate::control::SessionState;

/// `MAX_PAGE_LIMIT` of `local/sessions.ts`: the most messages one live page holds.
const LIVE_PAGE: usize = 256;
/// How many live pages a forward read walks back before it gives up on reaching an old cursor.
const WALK_PAGES: usize = 8;

/// Where a cursor reads from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Live,
    Saved,
}

impl Source {
    fn letter(self) -> char {
        match self {
            Source::Live => 'l',
            Source::Saved => 's',
        }
    }

    fn name(self) -> &'static str {
        match self {
            Source::Live => "live",
            Source::Saved => "saved",
        }
    }
}

/// What `after` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Cursor {
    /// The message at this index and on; `from` is None for `0`/`start`, which any source reads.
    At {
        index: usize,
        from: Option<(Source, String)>,
    },
    /// Only what arrives from now on.
    End,
}

pub(super) fn parse_cursor(text: &str) -> R<Cursor> {
    let text = text.trim();
    match text {
        "0" | "start" => {
            return Ok(Cursor::At {
                index: 0,
                from: None,
            });
        }
        "end" => return Ok(Cursor::End),
        _ => {}
    }
    let source = match text.chars().next() {
        Some('l') => Source::Live,
        Some('s') => Source::Saved,
        _ => return fail(bad_cursor(text)),
    };
    let Some((index, sig)) = text[1..].split_once('.') else {
        return fail(bad_cursor(text));
    };
    let sig_ok = sig.len() == 8 && sig.bytes().all(|byte| byte.is_ascii_hexdigit());
    let index_ok =
        !index.is_empty() && index.len() <= 9 && index.bytes().all(|b| b.is_ascii_digit());
    if !sig_ok || !index_ok {
        return fail(bad_cursor(text));
    }
    Ok(Cursor::At {
        index: index.parse().unwrap_or(0),
        from: Some((source, sig.to_ascii_lowercase())),
    })
}

fn bad_cursor(text: &str) -> String {
    format!(
        "\"{text}\" is no read cursor: pass the nextCursor a forward read returned, 0 to read from the first message, or end to read only what comes next."
    )
}

/// A short hash of where a transcript comes from.
pub(super) fn signature(parts: &[&str]) -> String {
    crate::hex(&Sha256::digest(parts.join("\n").as_bytes()))[..8].to_owned()
}

pub(super) fn cursor_text(source: Source, index: usize, sig: &str) -> String {
    format!("{}{index}.{sig}", source.letter())
}

/// The messages a source holds around the cursor: `known` starts at index `start` of `total`.
pub(super) struct Known<'a> {
    pub source: Source,
    pub sig: String,
    pub start: usize,
    pub total: usize,
    pub known: &'a [AgentMessage],
}

/// The forward page: the messages from the cursor on that fit `limit` and `READ_MAX_CHARS`.
pub(super) fn forward(known: &Known<'_>, cursor: &Cursor, limit: usize) -> Value {
    let end = known.start + known.known.len();
    let mut rolled_over = false;
    let mut source_changed = false;
    let mut skipped = 0;
    let newest = end.saturating_sub(limit).max(known.start);
    let from = match cursor {
        Cursor::End => end,
        Cursor::At { index, from } => {
            let same = from
                .as_ref()
                .is_none_or(|(source, sig)| *source == known.source && *sig == known.sig);
            if !same {
                source_changed = true;
                rolled_over = true;
                newest
            } else if *index > known.total {
                // The transcript is shorter than the cursor says: it was compacted or rewound.
                rolled_over = true;
                newest
            } else if *index < known.start {
                rolled_over = true;
                skipped = known.start - index;
                known.start
            } else {
                *index
            }
        }
    };
    let mut items = Vec::new();
    let mut chars = 0;
    let mut next = from;
    let mut cut_short = false;
    for (offset, message) in known.known[from - known.start..].iter().enumerate() {
        if items.len() >= limit {
            break;
        }
        let index = from + offset;
        let Some(text) = render_message(message) else {
            next = index + 1;
            continue;
        };
        let size = len16(&text);
        if chars + size > READ_MAX_CHARS && !items.is_empty() {
            break;
        }
        let text = if size > READ_MAX_CHARS {
            cut_short = true;
            cut(&text, READ_MAX_CHARS)
        } else {
            text
        };
        chars += size.min(READ_MAX_CHARS);
        items.push(json!({ "index": index, "role": message.role, "text": text }));
        next = index + 1;
    }
    json!({
        "source": known.source.name(),
        "from": from,
        "items": items,
        "nextCursor": cursor_text(known.source, next, &known.sig),
        "total": known.total,
        "truncated": next < known.total,
        "textCut": cut_short,
        "rolledOver": rolled_over,
        "skipped": skipped,
        "sourceChanged": source_changed,
    })
}

/// How the last assistant message ended (stock's `stopReason`), when there is one.
fn stop_reason(messages: &[AgentMessage]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|message| message.role == "assistant")
        .and_then(|message| message.stop_reason.clone())
        .filter(|reason| !reason.is_empty())
}

/// What a tab's status says about its process: `exitReason` when its omp ended, `disconnected` when only the link to
/// the device running it dropped (never an exit).
fn ending(tab: &ControlTab) -> (Value, bool) {
    let failure = tab.failure.clone().unwrap_or_default();
    match tab.status {
        TabStatus::Error if tab.device.is_some() && failure.contains("offline") => {
            (Value::Null, true)
        }
        TabStatus::Exited => (
            json!(if failure.is_empty() {
                "exited".to_owned()
            } else {
                failure
            }),
            false,
        ),
        TabStatus::Error => (
            json!(if failure.is_empty() {
                "error".to_owned()
            } else {
                failure
            }),
            false,
        ),
        _ => (Value::Null, false),
    }
}

impl AgentControl {
    /// A forward read of an open tab with omp up: its newest page, and older pages back to the cursor.
    pub(super) async fn follow_live(
        &self,
        target: &ControlTab,
        args: &ReadArgs,
        cursor: &Cursor,
    ) -> R<String> {
        let limit = args.limit.unwrap_or(READ_DEFAULT_MESSAGES);
        let response = self
            .transcript_command(
                target,
                json!({ "type": "get_transcript_page", "fromEnd": true, "limit": LIVE_PAGE }),
            )
            .await?;
        let data = response_data(&response, "Reading the transcript")?;
        let Some(mut page) = transcript_page(&data) else {
            return fail("The transcript page came back empty.");
        };
        let total = page.total_messages;
        let mut start = page
            .start_index
            .unwrap_or_else(|| total.saturating_sub(page.messages.len()));
        let mut messages = std::mem::take(&mut page.messages);
        let newest = messages.clone();
        // Only a cursor of this very transcript is worth walking back to.
        let want = match cursor {
            Cursor::At { index, from: None } => *index,
            Cursor::At {
                index,
                from: Some((Source::Live, sig)),
            } if *sig == signature(&[&target.tab_id]) => *index,
            _ => total,
        };
        let mut prev = page.prev_cursor.take();
        for _ in 0..WALK_PAGES {
            if want >= start {
                break;
            }
            let Some(back) = prev.take().filter(|cursor| !cursor.is_empty()) else {
                break;
            };
            let response = self
                .transcript_command(
                    target,
                    json!({ "type": "get_transcript_page", "cursor": back, "limit": LIVE_PAGE }),
                )
                .await?;
            // The transcript moved on meanwhile: what was read so far still stands; the rest is skipped.
            let Ok(data) = response_data(&response, "Reading the transcript") else {
                break;
            };
            let Some(older) = transcript_page(&data).filter(|older| older.total_messages == total)
            else {
                break;
            };
            let older_start = older
                .start_index
                .unwrap_or_else(|| start.saturating_sub(older.messages.len()));
            if older_start >= start || older_start + older.messages.len() != start {
                break;
            }
            let mut joined = older.messages;
            joined.append(&mut messages);
            messages = joined;
            start = older_start;
            prev = older.prev_cursor;
        }
        self.mem().collected.insert(target.tab_id.clone());
        let known = Known {
            source: Source::Live,
            sig: signature(&[&target.tab_id]),
            start,
            total,
            known: &messages,
        };
        let mut out = forward(&known, cursor, limit);
        let (exit_reason, disconnected) = ending(target);
        let state = SessionState::of(target.status, target.busy || target.resuming, waits(target));
        let fields = out.as_object_mut().expect("forward page is an object");
        fields.insert("session".into(), json!(target.tab_id));
        fields.insert("title".into(), json!(target.title));
        fields.insert("state".into(), json!(state));
        fields.insert("status".into(), json!(target.status.as_str()));
        fields.insert("stopReason".into(), json!(stop_reason(&newest)));
        fields.insert("exitReason".into(), exit_reason);
        fields.insert("disconnected".into(), json!(disconnected));
        fields.insert("released".into(), json!(false));
        fields.insert(
            "open".into(),
            json!(format!("open in tab {}", target.tab_id)),
        );
        Ok(out.to_string())
    }

    /// A forward read of a saved file: `tab` is the open tab whose omp is down and whose file answers, if any.
    pub(super) async fn follow_stored(
        &self,
        row: &StoredSession,
        args: &ReadArgs,
        cursor: &Cursor,
        tab: Option<&ControlTab>,
    ) -> R<String> {
        let (messages, now, open) = self.stored_read(row).await?;
        let limit = args.limit.unwrap_or(READ_DEFAULT_MESSAGES);
        let known = Known {
            source: Source::Saved,
            sig: signature(&[row.device.as_deref().unwrap_or("local"), &row.path]),
            start: 0,
            total: messages.len(),
            known: &messages,
        };
        let mut out = forward(&known, cursor, limit);
        // A live cursor that only the saved file answers now: the tab's omp let go of it.
        let released = matches!(
            cursor,
            Cursor::At {
                from: Some((Source::Live, _)),
                ..
            }
        );
        let (state, status, exit_reason, disconnected) = match tab {
            Some(tab) => {
                let (exit_reason, disconnected) = ending(tab);
                (
                    json!(SessionState::of(
                        tab.status,
                        tab.busy || tab.resuming,
                        waits(tab)
                    )),
                    json!(tab.status.as_str()),
                    exit_reason,
                    disconnected,
                )
            }
            None => (Value::Null, Value::Null, Value::Null, false),
        };
        let fields = out.as_object_mut().expect("forward page is an object");
        fields.insert(
            "session".into(),
            json!(tab.map_or(&now.id, |tab| &tab.tab_id)),
        );
        fields.insert(
            "title".into(),
            json!(crate::agentctl::service::text::stored_title(row)),
        );
        fields.insert("state".into(), state);
        fields.insert("status".into(), status);
        fields.insert("stopReason".into(), json!(stop_reason(&messages)));
        fields.insert("exitReason".into(), exit_reason);
        fields.insert("disconnected".into(), json!(disconnected));
        fields.insert("released".into(), json!(released));
        fields.insert("open".into(), json!(open));
        Ok(out.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, text: &str) -> AgentMessage {
        serde_json::from_value(json!({ "role": role, "content": text })).unwrap()
    }

    fn transcript(count: usize) -> Vec<AgentMessage> {
        (0..count)
            .map(|index| {
                message(
                    if index % 2 == 0 { "user" } else { "assistant" },
                    &format!("m{index}"),
                )
            })
            .collect()
    }

    fn page<'a>(
        source: Source,
        start: usize,
        total: usize,
        known: &'a [AgentMessage],
    ) -> Known<'a> {
        Known {
            source,
            sig: "abcdef01".into(),
            start,
            total,
            known,
        }
    }

    fn indexes(out: &Value) -> Vec<u64> {
        out["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["index"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn cursors_parse_and_refuse() {
        assert_eq!(
            parse_cursor("0").unwrap(),
            Cursor::At {
                index: 0,
                from: None
            }
        );
        assert_eq!(
            parse_cursor("start").unwrap(),
            Cursor::At {
                index: 0,
                from: None
            }
        );
        assert_eq!(parse_cursor("end").unwrap(), Cursor::End);
        assert_eq!(
            parse_cursor("l12.ABCDEF01").unwrap(),
            Cursor::At {
                index: 12,
                from: Some((Source::Live, "abcdef01".into()))
            }
        );
        for bad in [
            "",
            "12",
            "x1.abcdef01",
            "l.abcdef01",
            "l1.abc",
            "l1.zzzzzzzz",
            "s-1.abcdef01",
        ] {
            assert!(parse_cursor(bad).is_err(), "{bad}");
        }
        assert_eq!(cursor_text(Source::Saved, 7, "abcdef01"), "s7.abcdef01");
    }

    #[test]
    fn reads_forward_without_repeats() {
        let all = transcript(10);
        let known = page(Source::Saved, 0, 10, &all);
        let first = forward(&known, &parse_cursor("0").unwrap(), 4);
        assert_eq!(indexes(&first), [0, 1, 2, 3]);
        assert_eq!(first["truncated"], true);
        let next = parse_cursor(first["nextCursor"].as_str().unwrap()).unwrap();
        let second = forward(&known, &next, 100);
        assert_eq!(indexes(&second), [4, 5, 6, 7, 8, 9]);
        assert_eq!(second["truncated"], false);
        assert_eq!(second["rolledOver"], false);
        assert_eq!(second["nextCursor"], "s10.abcdef01");
        // Nothing new: an empty page with the same cursor.
        let third = forward(&known, &parse_cursor("s10.abcdef01").unwrap(), 100);
        assert!(indexes(&third).is_empty());
        assert_eq!(third["nextCursor"], "s10.abcdef01");
        // `end` reads nothing now and hands the cursor for what comes next.
        let end = forward(&known, &Cursor::End, 100);
        assert!(indexes(&end).is_empty());
        assert_eq!(end["nextCursor"], "s10.abcdef01");
    }

    #[test]
    fn a_cursor_out_of_reach_or_from_elsewhere_rolls_over() {
        let all = transcript(20);
        // Only messages 12.. are within reach.
        let known = page(Source::Live, 12, 20, &all[12..]);
        let gap = forward(&known, &parse_cursor("l5.abcdef01").unwrap(), 3);
        assert_eq!(indexes(&gap), [12, 13, 14]);
        assert_eq!(gap["rolledOver"], true);
        assert_eq!(gap["skipped"], 7);
        // A saved cursor on a live transcript: the newest page, flagged.
        let other = forward(&known, &parse_cursor("s5.abcdef01").unwrap(), 3);
        assert_eq!(indexes(&other), [17, 18, 19]);
        assert_eq!(other["sourceChanged"], true);
        assert_eq!(other["rolledOver"], true);
        // Another tab's cursor.
        let moved = forward(&known, &parse_cursor("l14.00000000").unwrap(), 3);
        assert_eq!(moved["sourceChanged"], true);
        // Past the end: the transcript was rewound.
        let past = forward(&known, &parse_cursor("l30.abcdef01").unwrap(), 2);
        assert_eq!(indexes(&past), [18, 19]);
        assert_eq!(past["rolledOver"], true);
        assert_eq!(past["sourceChanged"], false);
    }

    #[test]
    fn a_page_stops_at_its_size_and_the_next_starts_there() {
        let all: Vec<AgentMessage> = (0..40)
            .map(|index| message("assistant", &format!("{index} {}", "x".repeat(3_000))))
            .collect();
        let known = page(Source::Saved, 0, 40, &all);
        let mut cursor = parse_cursor("0").unwrap();
        let mut seen = Vec::new();
        for _ in 0..40 {
            let out = forward(&known, &cursor, 100);
            let chars: usize = out["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| len16(item["text"].as_str().unwrap()))
                .sum();
            assert!(chars <= READ_MAX_CHARS);
            seen.extend(indexes(&out));
            cursor = parse_cursor(out["nextCursor"].as_str().unwrap()).unwrap();
            if out["truncated"] == false {
                break;
            }
        }
        assert_eq!(seen, (0..40).collect::<Vec<u64>>());
    }

    #[test]
    fn a_dropped_link_is_no_exit() {
        let tab = |status: &str, failure: &str, device: Option<&str>| -> ControlTab {
            serde_json::from_value(json!({
                "tabId": "t", "status": status, "failure": failure, "device": device,
            }))
            .unwrap()
        };
        assert_eq!(
            ending(&tab(
                "error",
                "The device running this tab is offline",
                Some("d")
            )),
            (Value::Null, true)
        );
        assert_eq!(ending(&tab("exited", "", None)), (json!("exited"), false));
        assert_eq!(
            ending(&tab("error", "omp crashed", None)),
            (json!("omp crashed"), false)
        );
        assert_eq!(ending(&tab("ready", "", None)), (Value::Null, false));
    }

    #[test]
    fn signatures_are_short_and_stable() {
        assert_eq!(signature(&["a", "b"]).len(), 8);
        assert_eq!(signature(&["a", "b"]), signature(&["a", "b"]));
        assert_ne!(signature(&["a", "b"]), signature(&["ab"]));
    }
}
