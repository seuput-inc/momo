//! `momo_session_read` with `after`: reading a session forward from a cursor, so a caller that follows a run sees
//! every message once. The answer is JSON text (the CLI renders it; an agent reads it as is).
//!
//! The cursor is `{l|s}{index}.{session}.{tab}.{last}`: `l` for an open tab's live transcript, `s` for a saved file,
//! the index of the next message to read, then short hashes of the session (its saved file on its device, the same for
//! both sources), of the tab that answered (`00000000` for none) and of the run of up to `WINDOW` messages read
//! last before it (its length, one hex digit, then seven of its hash). `0` (or `start`) reads from the first message,
//! `end` from now on. The same session from the other source (its tab let go and only its saved file answers, or the
//! reverse) goes on right after the one place that run of messages appears, so repeated messages are neither read
//! twice nor skipped: the indexes of the two need not line up. A message is known by its role, its words and when it
//! was made, and that place must fit what was read: a saved file collapses compacted history, so it never holds more
//! than one row (its head, or a compaction's summary) before that point beyond what the live transcript held, and the
//! live transcript never holds fewer than one row less than the saved file. Where that run appears nowhere, more than
//! once, or only where it cannot fit, the read says so (`continuityUnverified`, with `rolledOver`) and starts at the
//! newest page rather than guess. Another session in the same tab (the tab switched sessions) reads
//! that session from its first message with `rolledOver` and `sessionSwitched`. A cursor of anything else restarts at
//! the newest page with `rolledOver`.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{LinkRead, READ_DEFAULT_MESSAGES};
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

/// No tab, or no message read yet.
const NONE: &str = "00000000";

/// Where a cursor was handed out: the source, the session, the tab that answered and the last message read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    pub source: Source,
    pub session: String,
    pub tab: String,
    pub last: String,
}

/// What `after` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Cursor {
    /// The message at this index and on; `from` is None for `0`/`start`, which any source reads.
    At { index: usize, from: Option<Mark> },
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
    let parts: Vec<&str> = text[1..].split('.').collect();
    let [index, session, tab, last] = parts.as_slice() else {
        return fail(bad_cursor(text));
    };
    let hash_ok = |sig: &str| sig.len() == 8 && sig.bytes().all(|byte| byte.is_ascii_hexdigit());
    let index_ok =
        !index.is_empty() && index.len() <= 9 && index.bytes().all(|b| b.is_ascii_digit());
    if !index_ok || ![session, tab, last].iter().all(|sig| hash_ok(sig)) {
        return fail(bad_cursor(text));
    }
    Ok(Cursor::At {
        index: index.parse().unwrap_or(0),
        from: Some(Mark {
            source,
            session: session.to_ascii_lowercase(),
            tab: tab.to_ascii_lowercase(),
            last: last.to_ascii_lowercase(),
        }),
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

pub(super) fn cursor_text(
    source: Source,
    index: usize,
    session: &str,
    tab: &str,
    last: &str,
) -> String {
    format!("{}{index}.{session}.{tab}.{last}", source.letter())
}

/// The session a transcript is: its saved file on the computer it runs on (the same whichever source reads it), or
/// the tab while it has no file yet.
pub(super) fn session_sig(device: Option<&str>, path: Option<&str>, tab_id: &str) -> String {
    match path.filter(|path| !path.is_empty()) {
        Some(path) => signature(&[device.unwrap_or("local"), path]),
        None => signature(&["unsaved", tab_id]),
    }
}

/// The tab that answers a read.
pub(super) fn tab_sig(tab_id: &str) -> String {
    signature(&["tab", tab_id])
}

/// One message, as the cursor remembers what was read last: its role, its words and when it was made (so a later
/// message of the same words is another message).
fn entry_sig(message: &AgentMessage) -> String {
    let made = message
        .timestamp
        .as_ref()
        .map_or_else(String::new, Value::to_string);
    signature(&[
        &message.role,
        &render_message(message).unwrap_or_default(),
        &made,
    ])
}

/// How many rows more than the other source one may hold before the same point: a saved file's head, or the
/// summary a compaction leaves in place of what it collapsed.
const HEAD_SLACK: usize = 1;

/// How many messages read last a cursor remembers, in order.
const WINDOW: usize = 8;

/// The mark of the messages read last (`run`, at most `WINDOW`, oldest first): their count, then their hash.
fn run_mark(run: &[AgentMessage]) -> String {
    if run.is_empty() {
        return NONE.to_owned();
    }
    let sigs: Vec<String> = run.iter().map(entry_sig).collect();
    let refs: Vec<&str> = sigs.iter().map(String::as_str).collect();
    format!("{:x}{}", run.len(), &signature(&refs)[..7])
}

/// The messages a source holds around the cursor: `known` starts at index `start` of `total`.
pub(super) struct Known<'a> {
    pub source: Source,
    pub session: String,
    pub tab: String,
    pub start: usize,
    pub total: usize,
    pub known: &'a [AgentMessage],
}

/// Where the same session read from the other source goes on: right after the one place the messages read last
/// appear in it, in order, where that place fits the `index` read up to in the cursor's source (live to saved: at
/// most `HEAD_SLACK` rows past it, since saving only collapses; saved to live: at most that many before it). None:
/// they appear nowhere it fits, or in more than one such place (repeated messages), so where to go on cannot be
/// told; nothing read yet goes on from the first message. Words alone vouch for that place only at the very index
/// read with no compaction before it: a place shifted from it, or behind a compaction's summary, needs every message
/// of the run to carry when it was made (else a later message of the same words could stand in for one collapsed).
fn aligned(known: &Known<'_>, mark: &Mark, index: usize) -> Option<usize> {
    if mark.last == NONE {
        return (index == 0 && known.start == 0).then_some(0);
    }
    let length = usize::from_str_radix(&mark.last[..1], 16).ok()?;
    if length == 0 || length > WINDOW || length > known.known.len() {
        return None;
    }
    let mut found = known
        .known
        .windows(length)
        .enumerate()
        .filter(|(_, run)| run_mark(run) == mark.last)
        .map(|(offset, _)| known.start + offset + length)
        .filter(|&at| match mark.source {
            Source::Live => at <= index + HEAD_SLACK,
            Source::Saved => at + HEAD_SLACK >= index,
        });
    let at = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let begin = at - length - known.start;
    let collapsed = known.known[..begin]
        .iter()
        .any(|message| message.role == "compactionSummary");
    let stamped = known.known[begin..begin + length].iter().all(|message| {
        message
            .timestamp
            .as_ref()
            .is_some_and(|made| !made.is_null())
    });
    ((at == index && !collapsed) || stamped).then_some(at)
}

/// The forward page: the messages from the cursor on that fit `limit` and `READ_MAX_CHARS`.
pub(super) fn forward(known: &Known<'_>, cursor: &Cursor, limit: usize) -> Value {
    let end = known.start + known.known.len();
    let mut rolled_over = false;
    let mut source_changed = false;
    let mut session_switched = false;
    let mut unverified = false;
    let mut skipped = 0;
    let newest = end.saturating_sub(limit).max(known.start);
    let mut by_index = |index: usize, rolled_over: &mut bool| {
        if index > known.total {
            // The transcript is shorter than the cursor says: it was compacted or rewound.
            *rolled_over = true;
            newest
        } else if index < known.start {
            *rolled_over = true;
            skipped = known.start - index;
            known.start
        } else {
            index
        }
    };
    let from = match cursor {
        Cursor::End => end,
        Cursor::At { index, from: None } => by_index(*index, &mut rolled_over),
        Cursor::At {
            index,
            from: Some(mark),
        } => {
            if mark.session == known.session && mark.source == known.source {
                by_index(*index, &mut rolled_over)
            } else if mark.session == known.session {
                source_changed = true;
                aligned(known, mark, *index).unwrap_or_else(|| {
                    rolled_over = true;
                    unverified = true;
                    newest
                })
            } else if mark.tab != NONE && mark.tab == known.tab {
                // The tab holds another session now: it is read from its first message.
                session_switched = true;
                rolled_over = true;
                skipped = known.start;
                known.start
            } else {
                source_changed = true;
                rolled_over = true;
                newest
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
    let last = if next > known.start {
        let upto = next - known.start;
        run_mark(&known.known[upto.saturating_sub(WINDOW)..upto])
    } else {
        match cursor {
            Cursor::At {
                from: Some(mark), ..
            } if mark.session == known.session && next > 0 => mark.last.clone(),
            _ => NONE.to_owned(),
        }
    };
    json!({
        "source": known.source.name(),
        "from": from,
        "items": items,
        "nextCursor": cursor_text(known.source, next, &known.session, &known.tab, &last),
        "total": known.total,
        "truncated": next < known.total,
        "textCut": cut_short,
        "rolledOver": rolled_over,
        "skipped": skipped,
        "sourceChanged": source_changed,
        "sessionSwitched": session_switched,
        "continuityUnverified": unverified,
    })
}

/// A forward read of a paired tab while the link to its computer is down (it reconnects, or the read could not
/// reach it): nothing was read, the cursor comes back as it was, and `disconnected` says so (never an exit, never a
/// failed read). Its title is left out: whether the host lets agents see it cannot be asked now.
pub(super) fn disconnected(target: &ControlTab, after: &str) -> String {
    json!({
        "source": "live",
        "from": null,
        "items": [],
        "nextCursor": after,
        "total": null,
        "truncated": false,
        "textCut": false,
        "rolledOver": false,
        "skipped": 0,
        "sourceChanged": false,
        "sessionSwitched": false,
        "session": target.tab_id,
        "state": null,
        "status": target.status.as_str(),
        "stopReason": null,
        "exitReason": null,
        "disconnected": true,
        "released": false,
        "open": format!("open in tab {}", target.tab_id),
    })
    .to_string()
}

/// A paired tab whose link to its computer is down now: it reconnects (`starting` with `reconnecting`, what the
/// remote sidecar says once the link drops) or its host went offline.
pub(super) fn link_down(tab: &ControlTab) -> bool {
    tab.device.is_some()
        && (tab.reconnecting
            || (tab.status == TabStatus::Error
                && tab
                    .failure
                    .as_deref()
                    .is_some_and(|failure| failure.contains("offline"))))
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
    if link_down(tab) {
        return (Value::Null, true);
    }
    let failure = tab.failure.clone().unwrap_or_default();
    match tab.status {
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
        let asked = self
            .transcript_command(
                LinkRead::Retry,
                target,
                json!({ "type": "get_transcript_page", "fromEnd": true, "limit": LIVE_PAGE }),
            )
            .await;
        let response = match asked {
            Ok(response) => response,
            // The link to a paired tab's computer dropped or timed out before the read: no exit, no failed read.
            Err(error)
                if target.device.is_some()
                    && (error.has_code("remote_offline") || error.has_code("timeout")) =>
            {
                return Ok(disconnected(target, args.after.as_deref().unwrap_or("end")));
            }
            Err(error) => return Err(error),
        };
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
        let session = session_sig(
            target.device.as_deref(),
            target.session_path.as_deref(),
            &target.tab_id,
        );
        let tab = tab_sig(&target.tab_id);
        // Only a cursor of this very session is worth walking back to (to the message before it, which the same
        // session's saved cursor names); another session of this tab reads from its first message.
        let want = match cursor {
            Cursor::At { index, from: None } => *index,
            Cursor::At {
                index,
                from: Some(mark),
            } if mark.session == session => index.saturating_sub(1),
            Cursor::At {
                from: Some(mark), ..
            } if mark.tab == tab => 0,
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
                    LinkRead::Retry,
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
            session,
            tab,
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
        let (messages, now, open) = self.stored_read(LinkRead::Retry, row).await?;
        let limit = args.limit.unwrap_or(READ_DEFAULT_MESSAGES);
        let known = Known {
            source: Source::Saved,
            session: session_sig(row.device.as_deref(), Some(&row.path), ""),
            tab: tab.map_or_else(|| NONE.to_owned(), |tab| tab_sig(&tab.tab_id)),
            start: 0,
            total: messages.len(),
            known: &messages,
        };
        let mut out = forward(&known, cursor, limit);
        // A live cursor that only the saved file answers now: the tab's omp let go of it.
        let released = matches!(
            cursor,
            Cursor::At {
                from: Some(Mark {
                    source: Source::Live,
                    ..
                }),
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
                stamped(
                    if index % 2 == 0 { "user" } else { "assistant" },
                    &format!("m{index}"),
                    index as u64 + 1,
                )
            })
            .collect()
    }

    fn stamped(role: &str, text: &str, at: u64) -> AgentMessage {
        serde_json::from_value(json!({ "role": role, "content": text, "timestamp": at })).unwrap()
    }

    fn page<'a>(
        source: Source,
        start: usize,
        total: usize,
        known: &'a [AgentMessage],
    ) -> Known<'a> {
        Known {
            source,
            session: "abcdef01".into(),
            tab: "11111111".into(),
            start,
            total,
            known,
        }
    }

    fn at(text: &str) -> Cursor {
        parse_cursor(text).unwrap()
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
            parse_cursor("l12.ABCDEF01.11111111.00000000").unwrap(),
            Cursor::At {
                index: 12,
                from: Some(Mark {
                    source: Source::Live,
                    session: "abcdef01".into(),
                    tab: "11111111".into(),
                    last: NONE.into(),
                })
            }
        );
        for bad in [
            "",
            "12",
            "l1.abcdef01",
            "x1.abcdef01.11111111.00000000",
            "l.abcdef01.11111111.00000000",
            "l1.abc.11111111.00000000",
            "l1.zzzzzzzz.11111111.00000000",
            "l1.abcdef01.11111111",
            "s-1.abcdef01.11111111.00000000",
        ] {
            assert!(parse_cursor(bad).is_err(), "{bad}");
        }
        assert_eq!(
            cursor_text(Source::Saved, 7, "abcdef01", NONE, "22222222"),
            "s7.abcdef01.00000000.22222222"
        );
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
        let tail = format!("s10.abcdef01.11111111.{}", run_mark(&all[2..10]));
        assert_eq!(second["nextCursor"], tail);
        // Nothing new: an empty page with the same cursor.
        let third = forward(&known, &at(&tail), 100);
        assert!(indexes(&third).is_empty());
        assert_eq!(third["nextCursor"], tail);
        // `end` reads nothing now and hands the cursor for what comes next.
        let end = forward(&known, &Cursor::End, 100);
        assert!(indexes(&end).is_empty());
        assert_eq!(end["nextCursor"], tail);
    }

    #[test]
    fn a_cursor_out_of_reach_or_from_elsewhere_rolls_over() {
        let all = transcript(20);
        // Only messages 12.. are within reach.
        let known = page(Source::Live, 12, 20, &all[12..]);
        let gap = forward(&known, &at("l5.abcdef01.11111111.00000000"), 3);
        assert_eq!(indexes(&gap), [12, 13, 14]);
        assert_eq!(gap["rolledOver"], true);
        assert_eq!(gap["skipped"], 7);
        // Another session's cursor from another tab: the newest page, flagged.
        let other = forward(&known, &at("s5.99999999.00000000.00000000"), 3);
        assert_eq!(indexes(&other), [17, 18, 19]);
        assert_eq!(other["sourceChanged"], true);
        assert_eq!(other["rolledOver"], true);
        assert_eq!(other["sessionSwitched"], false);
        let moved = forward(&known, &at("l14.99999999.22222222.00000000"), 3);
        assert_eq!(moved["sourceChanged"], true);
        // Past the end: the transcript was rewound.
        let past = forward(&known, &at("l30.abcdef01.11111111.00000000"), 2);
        assert_eq!(indexes(&past), [18, 19]);
        assert_eq!(past["rolledOver"], true);
        assert_eq!(past["sourceChanged"], false);
    }

    #[test]
    fn the_same_session_goes_on_from_live_to_saved_with_nothing_twice() {
        let live = transcript(10);
        let live_page = Known {
            source: Source::Live,
            ..page(Source::Live, 0, 10, &live)
        };
        let first = forward(&live_page, &at("0"), 6);
        assert_eq!(indexes(&first), [0, 1, 2, 3, 4, 5]);
        let cursor = at(first["nextCursor"].as_str().unwrap());
        // The tab let go: its saved file answers, one message longer at its head (its indexes are not the live ones),
        // with two more messages since.
        let mut saved = vec![message("user", "header")];
        saved.extend(transcript(12));
        let saved_page = Known {
            source: Source::Saved,
            tab: NONE.into(),
            ..page(Source::Saved, 0, 13, &saved)
        };
        let next = forward(&saved_page, &cursor, 100);
        assert_eq!(indexes(&next), (7..13).collect::<Vec<u64>>());
        assert!(next["items"][0]["text"].as_str().unwrap().contains("m6"));
        assert_eq!(next["sourceChanged"], true);
        assert_eq!(next["rolledOver"], false);
        assert_eq!(next["continuityUnverified"], false);
        // Nothing read before: from the first message.
        let none = forward(&saved_page, &at("l0.abcdef01.11111111.00000000"), 2);
        assert_eq!(indexes(&none), [0, 1]);
        assert_eq!(none["rolledOver"], false);
    }

    #[test]
    fn repeated_messages_go_on_from_live_to_saved_with_none_twice_and_none_skipped() {
        let live = vec![
            stamped("user", "start", 1),
            stamped("assistant", "working", 2),
            stamped("assistant", "same", 3),
            stamped("assistant", "same", 4),
            stamped("user", "next", 5),
        ];
        // The saved file holds one more row at its head, and one message more since.
        let mut saved = vec![stamped("user", "header", 0)];
        saved.extend(live.iter().cloned());
        saved.push(stamped("assistant", "done", 6));
        let live_page = page(Source::Live, 0, live.len(), &live);
        let saved_page = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, saved.len(), &saved)
        };
        let texts = |out: &Value| -> Vec<String> {
            out["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["text"].as_str().unwrap().to_owned())
                .collect()
        };
        // Cut after each place: between the two equal messages, after both, and before them.
        for read in 1..=live.len() {
            let first = forward(&live_page, &at("0"), read);
            let cursor = at(first["nextCursor"].as_str().unwrap());
            let rest = forward(&saved_page, &cursor, 100);
            assert_eq!(rest["continuityUnverified"], false, "cut {read}: {rest}");
            assert_eq!(rest["rolledOver"], false, "cut {read}");
            let mut seen = texts(&first);
            seen.extend(texts(&rest));
            let whole: Vec<String> = saved[1..]
                .iter()
                .map(|message| render_message(message).unwrap())
                .collect();
            assert_eq!(seen, whole, "cut {read}: nothing twice, nothing skipped");
        }
        // The run read last appears twice in the other source: not told apart, so said so rather than guessed.
        let repeated: Vec<AgentMessage> = (0..6).map(|_| message("assistant", "same")).collect();
        let short = page(Source::Live, 0, 2, &repeated[..2]);
        let cursor = at(forward(&short, &at("0"), 2)["nextCursor"].as_str().unwrap());
        let ambiguous = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, 6, &repeated)
        };
        let out = forward(&ambiguous, &cursor, 100);
        assert_eq!(out["continuityUnverified"], true, "{out}");
        assert_eq!(out["rolledOver"], true);
    }

    #[test]
    fn a_compaction_that_dropped_what_was_read_never_jumps_to_a_later_message_of_the_same_words() {
        let made = |role: &str, text: &str, at: u64| -> AgentMessage {
            serde_json::from_value(json!({ "role": role, "content": text, "timestamp": at }))
                .unwrap()
        };
        let texts = |out: &Value| -> Vec<String> {
            out["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["text"].as_str().unwrap().to_owned())
                .collect()
        };
        for stamped in [true, false] {
            let row = |role: &str, text: &str, at: u64| {
                if stamped {
                    made(role, text, at)
                } else {
                    message(role, text)
                }
            };
            // Live read its first message, a short "계속".
            let live = vec![row("user", "계속", 1)];
            let live_page = page(Source::Live, 0, 1, &live);
            let first = forward(&live_page, &at("0"), 10);
            assert_eq!(texts(&first), ["[user] 계속"]);
            let cursor = at(first["nextCursor"].as_str().unwrap());
            // A compaction collapsed it since; a later "계속" stays in the saved file after messages never read.
            let saved = vec![
                row("compactionSummary", "요약", 5),
                row("assistant", "작업 중", 6),
                row("user", "결과는?", 7),
                row("user", "계속", 8),
                row("assistant", "끝", 9),
            ];
            let saved_page = Known {
                tab: NONE.into(),
                ..page(Source::Saved, 0, saved.len(), &saved)
            };
            let rest = forward(&saved_page, &cursor, 100);
            assert_eq!(
                rest["continuityUnverified"], true,
                "stamped {stamped}: {rest}"
            );
            assert_eq!(rest["rolledOver"], true, "stamped {stamped}");
            assert_eq!(rest["sourceChanged"], true);
        }
        // Stamped, the same words at another time are another message even where the place would fit.
        let live = vec![made("user", "계속", 1)];
        let cursor = at(
            forward(&page(Source::Live, 0, 1, &live), &at("0"), 10)["nextCursor"]
                .as_str()
                .unwrap(),
        );
        let saved = vec![made("user", "계속", 2), made("assistant", "끝", 3)];
        let saved_page = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, 2, &saved)
        };
        assert_eq!(
            forward(&saved_page, &cursor, 100)["continuityUnverified"],
            true
        );
        // The same message (same time) goes on with nothing twice and nothing skipped.
        let saved = vec![made("user", "계속", 1), made("assistant", "끝", 3)];
        let saved_page = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, 2, &saved)
        };
        let rest = forward(&saved_page, &cursor, 100);
        assert_eq!(rest["continuityUnverified"], false, "{rest}");
        assert_eq!(texts(&rest), ["[assistant] 끝"]);
    }

    #[test]
    fn an_unstamped_message_one_row_on_behind_a_compaction_is_no_proof_of_where_to_go_on() {
        // Live read one "계속" that carries no time it was made.
        let live = vec![message("user", "계속")];
        let cursor = at(
            forward(&page(Source::Live, 0, 1, &live), &at("0"), 10)["nextCursor"]
                .as_str()
                .unwrap(),
        );
        // A compaction collapsed it; a later "계속" (no time either) sits one row on, behind the summary.
        let saved = vec![
            message("compactionSummary", "요약"),
            message("user", "계속"),
            message("assistant", "답변"),
        ];
        let saved_page = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, 3, &saved)
        };
        let rest = forward(&saved_page, &cursor, 100);
        assert_eq!(rest["continuityUnverified"], true, "{rest}");
        assert_eq!(rest["rolledOver"], true);
        // Not gone on past the later "계속" as if it were the one read: from the newest page, which holds it (the
        // summary row shows no item).
        assert_eq!(indexes(&rest), [1, 2]);
        // At the very index read, with no compaction before it, the words still do.
        let same = vec![message("user", "계속"), message("assistant", "답변")];
        let same_page = Known {
            tab: NONE.into(),
            ..page(Source::Saved, 0, 2, &same)
        };
        let next = forward(&same_page, &cursor, 100);
        assert_eq!(next["continuityUnverified"], false, "{next}");
        assert_eq!(indexes(&next), [1]);
    }

    #[test]
    fn another_session_in_the_same_tab_reads_from_its_start() {
        let all = transcript(8);
        let known = page(Source::Live, 0, 8, &all);
        // The tab's cursor of the session it held before.
        let switched = forward(&known, &at("l5.99999999.11111111.33333333"), 3);
        assert_eq!(indexes(&switched), [0, 1, 2]);
        assert_eq!(switched["rolledOver"], true);
        assert_eq!(switched["sessionSwitched"], true);
        assert_eq!(switched["sourceChanged"], false);
        // Its live window starting later: what is out of reach is counted as skipped.
        let later = page(Source::Live, 3, 8, &all[3..]);
        let out = forward(&later, &at("l5.99999999.11111111.33333333"), 2);
        assert_eq!(indexes(&out), [3, 4]);
        assert_eq!(out["skipped"], 3);
        // The live signature holds the session, not only the tab.
        assert_ne!(
            session_sig(None, Some("a.jsonl"), "t"),
            session_sig(None, Some("b.jsonl"), "t")
        );
        assert_eq!(
            session_sig(Some("d"), Some("a.jsonl"), "t"),
            session_sig(Some("d"), Some("a.jsonl"), "")
        );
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
        // The remote sidecar's own shape once its link drops: `starting` with `reconnecting`.
        let reconnecting: ControlTab = serde_json::from_value(json!({
            "tabId": "t", "status": "starting", "device": "d", "reconnecting": true,
        }))
        .unwrap();
        assert!(link_down(&reconnecting));
        assert_eq!(ending(&reconnecting), (Value::Null, true));
        let page: Value = serde_json::from_str(&disconnected(
            &reconnecting,
            "l3.abcdef01.11111111.00000000",
        ))
        .unwrap();
        assert_eq!(page["disconnected"], true);
        assert_eq!(page["exitReason"], Value::Null);
        assert_eq!(page["nextCursor"], "l3.abcdef01.11111111.00000000");
        assert_eq!(page["items"], json!([]));
        assert!(page.get("title").is_none());
        // A local tab starting is no dropped link.
        let local: ControlTab = serde_json::from_value(json!({
            "tabId": "t", "status": "starting", "reconnecting": true,
        }))
        .unwrap();
        assert!(!link_down(&local));
    }

    #[test]
    fn signatures_are_short_and_stable() {
        assert_eq!(signature(&["a", "b"]).len(), 8);
        assert_eq!(signature(&["a", "b"]), signature(&["a", "b"]));
        assert_ne!(signature(&["a", "b"]), signature(&["ab"]));
    }
}
