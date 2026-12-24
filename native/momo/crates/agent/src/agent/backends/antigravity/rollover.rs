//! When a chat goes on in a new agy conversation, and what that conversation is told of the earlier one.
//!
//! agy reads its whole stored conversation at `session/resume`, also what it folded out of the model's context long
//! ago. A chat that grew for days then answers no resume within the handshake limit, and it never would again. ACP
//! offers no way to shorten a conversation, so Momo starts a new one with a bounded account of the journal, as it
//! already did for images ([`super::media`]). Three things lead there beside images:
//!
//! - **Before agy is asked**: the occupancy agy measured is past the point Direct API compacts at
//!   ([`occupied`]), or the conversation to resume holds more than agy could still show the model ([`outgrown`]).
//! - **After agy could not**: `session/resume` ran out of time or was refused for its size, or the model refused the
//!   prompt as too long ([`too_large`]).
//! - **When the person asks** (`/compact`): the journal remembers it, and the next message goes there.
//!
//! A turn moves at most once. The journal, the tab and the chat stay the same.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde_json::Value;

use crate::agent::backends::direct_api::{
    ConversationMessage, ConversationRole, excerpt, message_tokens,
};
use crate::agent::context_window::{self, Overflow, compaction_point};

/// A new conversation could not be opened, or did not answer. Its message says so.
pub(super) const FAILED_CODE: &str = "antigravity_rollover_failed";
/// The message does not fit even a conversation that holds nothing else.
pub(super) const LIMIT_CODE: &str = "antigravity_context_limit";
pub(super) const REFUSED: &str = "This message and what it needs don't fit the model's context window. Shorten it or \
     choose a model with a larger window.";

/// The account of the messages that do not fit word for word takes a quarter of the room, at most this many bytes
/// (about 10k tokens, what Direct API carries beside a summary).
const BRIEF_BYTES: usize = 40_000;
const MAX_FILES: usize = 60;

/// Why the chat moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reason {
    /// Its images ([`super::media`]).
    Media,
    /// It is too large to resume or to go on in.
    Size,
    /// The conversation it already moved to never took the earlier messages, or the person asked for a new one.
    Pending,
}

impl Reason {
    /// What the new conversation is told.
    pub(super) const fn words(self) -> &'static str {
        match self {
            Self::Media => "the earlier one held more images than one request can carry",
            Self::Size => "the earlier one had grown too large to go on in",
            Self::Pending => "the earlier one could not go on or was compacted",
        }
    }

    pub(super) const fn failed_code(self) -> &'static str {
        match self {
            Self::Media | Self::Pending => super::media::RECOVERY_CODE,
            Self::Size => FAILED_CODE,
        }
    }

    /// The code and words of a move that failed with `message`. A spent quota keeps its own.
    pub(super) fn failed(self, message: &str) -> (String, String) {
        let (code, message) =
            super::normalize_antigravity_error(self.failed_code(), None, message, None);
        if code != FAILED_CODE {
            return (code, message);
        }
        let message = format!(
            "This conversation had grown too large for Antigravity, and going on in a new one failed: {message}. The \
             chat is unchanged. Send the message again to retry."
        );
        (code, message)
    }
}

/// Whether agy, or the model behind it, gave up on a conversation for its size. A rate limit is none, nor is a
/// refusal of images, which [`super::media`] reads.
pub(super) fn too_large(text: &str) -> bool {
    matches!(
        context_window::overflow(None, text),
        Some(Overflow::Tokens(_) | Overflow::Payload)
    ) || text
        // gRPC's cap on one message, which agy's own service is called with.
        .to_ascii_lowercase()
        .contains("message larger than max")
}

/// Whether `used` tokens (as agy measured them) with `prompt` more leave the model no room to answer. The same point
/// as Direct API's, so the ring's colours mean one thing.
pub(super) fn occupied(used: u64, prompt: &str, window: u64) -> bool {
    used.saturating_add(context_window::estimate_tokens(prompt)) >= compaction_point(window, 0)
}

/// Whether a conversation to resume holds twice what the model can see. agy has folded most of it by then, so the
/// model gains nothing from what a resume still has to read. Only a resume pays for that: a live one goes on.
pub(super) fn outgrown(held: &[ConversationMessage], window: u64) -> bool {
    let limit = window.saturating_mul(2);
    let mut tokens = 0u64;
    held.iter().any(|message| {
        tokens = tokens.saturating_add(message_tokens(message));
        tokens >= limit
    })
}

/// The most bytes a new conversation starts with: half the point, at the estimate's four bytes per token, so that a
/// small window is not full again at once.
pub(super) fn replay_limit(limit: usize, window: Option<u64>) -> usize {
    window.map_or(limit, |window| {
        limit.min(usize::try_from(compaction_point(window, 0) * 2).unwrap_or(limit))
    })
}

/// The bytes of `budget` an account of what is left out may take.
pub(super) fn brief_room(budget: usize) -> usize {
    (budget / 4).min(BRIEF_BYTES)
}

/// What the person asked to keep, as the new conversation reads it.
pub(super) fn focus_line(focus: &str) -> String {
    let words = excerpt(focus.trim(), 2_000);
    format!(" The person asked to keep this above all: {words}\n")
}

/// The files the chat's finished edits named, the latest ones: a replay carries no tool call.
pub(super) fn files_line(messages: &[ConversationMessage]) -> Option<String> {
    let mut done = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut files = Vec::new();
    for message in messages.iter().rev() {
        if message.role == ConversationRole::Tool && !message.is_error {
            done.extend(message.tool_call_id.as_deref());
        }
        for call in message.tool_calls.iter().rev() {
            if done.contains(call.call_id.as_str())
                && let Some(path) = edited_file(&call.name, &call.arguments)
                && files.len() < MAX_FILES
                && path.len() <= 500
                && seen.insert(path)
            {
                files.push(path);
            }
        }
    }
    files.reverse();
    (!files.is_empty()).then(|| format!(" Files changed so far: {}.", files.join(", ")))
}

/// agy titles a call as it likes ("Edit main.rs"), so what it was given tells an edit as well as its name does.
fn edited_file<'a>(name: &str, arguments: &'a Value) -> Option<&'a str> {
    let writes = crate::agent::bot_guard::file_writer_name(name)
        || [
            "CodeContent",
            "ReplacementContent",
            "ReplacementChunks",
            "new_string",
            "content",
        ]
        .iter()
        .any(|key| arguments.get(*key).is_some());
    if !writes {
        return None;
    }
    [
        "TargetFile",
        "AbsolutePath",
        "file_path",
        "filePath",
        "Path",
        "path",
    ]
    .iter()
    .find_map(|key| arguments.get(*key)?.as_str())
    .filter(|path| !path.trim().is_empty())
}

/// The account of `older`, the messages left out, in at most `room` bytes: what the person first asked, what matches
/// `focus`, then the rest of their messages and the answers that closed a turn, the newest first. `note`: carry the
/// latest digest Momo gave a bot too, when no message sent whole has one.
pub(super) fn brief(
    older: &[ConversationMessage],
    focus: Option<&str>,
    note: bool,
    room: usize,
) -> String {
    let words: Vec<String> = focus
        .unwrap_or_default()
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
        .filter(|word| word.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect();
    let mut out = String::new();
    if note
        && let Some(digest) = older
            .iter()
            .enumerate()
            .rev()
            .filter(|(at, _)| !super::media::unsent(older, *at))
            .find_map(|(_, message)| bot_note(&message.content))
        && digest.len() <= room / 4
    {
        let _ = writeln!(out, "{digest}");
    }
    let mut candidates = Vec::new();
    for (at, message) in older.iter().enumerate() {
        if super::media::unsent(older, at) {
            continue;
        }
        let (label, text) = match message.role {
            ConversationRole::User => ("Person", super::media::said(&message.content)),
            // Only the answer a turn ended on: progress reports in between decided nothing.
            ConversationRole::Assistant
                if !message.is_error
                    && message.tool_calls.is_empty()
                    && older
                        .get(at + 1)
                        .is_none_or(|next| next.role == ConversationRole::User) =>
            {
                let mut text = message.content.clone();
                super::clean_saved_reply(&mut text);
                ("Answered", text)
            }
            _ => continue,
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let lower = (!words.is_empty()).then(|| text.to_lowercase());
        let matches =
            lower.is_some_and(|text| words.iter().any(|word| text.contains(word.as_str())));
        let person = message.role == ConversationRole::User;
        let (rank, share) = match (matches, person) {
            _ if person && candidates.is_empty() => (0, 2_048),
            (true, _) => (1, 2_048),
            (false, true) => (2, 1_024),
            (false, false) => (3, 512),
        };
        candidates.push((
            rank,
            at,
            format!("{label}: {}\n", excerpt(text, share.min(room / 4))),
        ));
    }
    candidates.sort_by_key(|(rank, at, _)| (*rank, std::cmp::Reverse(*at)));
    let mut left = room.saturating_sub(out.len());
    candidates.retain(|(_, _, line)| {
        let fits = line.len() <= left;
        if fits {
            left -= line.len();
        }
        fits
    });
    candidates.sort_by_key(|(_, at, _)| *at);
    out.extend(candidates.into_iter().map(|(_, _, line)| line));
    out
}

/// The digest Momo put after a bot's message (`<momo-bot-note>`).
fn bot_note(text: &str) -> Option<&str> {
    let start = text.rfind("<momo-bot-note>\n")?;
    let end = text[start..].find("</momo-bot-note>")? + start + "</momo-bot-note>".len();
    Some(&text[start..end])
}

pub(super) fn has_bot_note(text: &str) -> bool {
    bot_note(text).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::RecordedToolCall;
    use serde_json::json;

    fn call(id: &str, name: &str, arguments: Value) -> ConversationMessage {
        ConversationMessage::assistant_with_tools(
            String::new(),
            vec![RecordedToolCall {
                call_id: id.into(),
                name: name.into(),
                arguments,
            }],
        )
    }

    #[test]
    fn only_a_refusal_for_size_is_one() {
        for text in [
            "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
            "INVALID_ARGUMENT: context window exceeded",
            "rpc error: code = ResourceExhausted desc = grpc: received message larger than max (5194304 vs. 4194304)",
        ] {
            assert!(too_large(text), "{text}");
        }
        for text in [
            "RESOURCE_EXHAUSTED: Quota exceeded",
            "HTTP 400 INVALID_ARGUMENT: Too many images in the request",
            "Request contains an invalid argument.",
            "upstream unavailable",
        ] {
            assert!(!too_large(text), "{text}");
        }
    }

    #[test]
    fn the_occupancy_point_follows_the_window_and_counts_the_new_message() {
        assert!(!occupied(600_000, "go on", 1_000_000));
        assert!(occupied(690_000, "", 1_000_000));
        assert!(occupied(600_000, "", 200_000));
        assert!(!occupied(169_000, "go on", 200_000));
        assert!(occupied(169_000, &"word".repeat(1_000), 200_000));
    }

    #[test]
    fn only_a_conversation_past_twice_its_window_is_not_resumed() {
        let long = ConversationMessage::tool_result("1", "read", "x".repeat(40_000), false);
        assert!(!outgrown(std::slice::from_ref(&long), 10_000));
        assert!(outgrown(&[long.clone(), long], 10_000));
        assert!(!outgrown(&[], 10_000));
    }

    #[test]
    fn a_small_window_starts_half_empty_and_a_large_one_keeps_the_whole_budget() {
        assert_eq!(replay_limit(150_000, Some(1_000_000)), 150_000);
        assert_eq!(replay_limit(150_000, Some(128_000)), 150_000);
        assert_eq!(replay_limit(150_000, Some(32_000)), 31_232);
        assert_eq!(replay_limit(150_000, None), 150_000);
    }

    #[test]
    fn finished_edits_name_their_files_once_whatever_agy_titles_them() {
        let messages = [
            call(
                "1",
                "Edit main.rs",
                json!({"TargetFile":"/r/main.rs","ReplacementContent":"x"}),
            ),
            ConversationMessage::tool_result("1", "Edit main.rs", "ok", false),
            call(
                "2",
                "write_to_file",
                json!({"TargetFile":"/r/denied.rs","CodeContent":"x"}),
            ),
            ConversationMessage::tool_result("2", "write_to_file", "denied", true),
            call("3", "View main.rs", json!({"AbsolutePath":"/r/read.rs"})),
            ConversationMessage::tool_result("3", "View main.rs", "text", false),
            call(
                "4",
                "Edit main.rs",
                json!({"TargetFile":"/r/main.rs","ReplacementContent":"y"}),
            ),
            ConversationMessage::tool_result("4", "Edit main.rs", "ok", false),
            call(
                "5",
                "Create a.rs",
                json!({"TargetFile":"/r/unanswered.rs","CodeContent":"x"}),
            ),
        ];
        assert_eq!(
            files_line(&messages).unwrap(),
            " Files changed so far: /r/main.rs."
        );
        assert!(files_line(&messages[4..6]).is_none());
    }

    #[test]
    fn the_account_keeps_the_first_request_the_focus_and_the_newest_within_its_room() {
        let mut older = vec![ConversationMessage::user("Build the importer")];
        older.push(ConversationMessage::assistant("Let me look first"));
        older.push(call("1", "ls", json!({})));
        older.push(ConversationMessage::tool_result("1", "ls", "SECRET", false));
        older.push(ConversationMessage::assistant(
            "We settled on the CSV schema v2",
        ));
        for i in 0..200 {
            older.push(ConversationMessage::user(format!(
                "step {i} {}",
                "pad ".repeat(60)
            )));
            older.push(ConversationMessage::assistant(format!("did {i}")));
        }
        let text = brief(&older, Some("the schema"), true, 8_000);
        assert!(text.len() <= 8_000, "{}", text.len());
        assert!(text.starts_with("Person: Build the importer\nAnswered: We settled on the CSV"));
        assert!(text.contains("Person: step 199 "), "{text}");
        assert!(!text.contains("step 0 "), "{text}");
        for hidden in ["SECRET", "Let me look"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
        assert!(!brief(&older, None, true, 8_000).contains("schema v2"));
        assert!(brief(&older, None, true, 0).is_empty());
    }

    #[test]
    fn a_bots_latest_digest_goes_along_only_where_no_whole_message_has_one() {
        let note = |n| format!("hi {n}\n\n<momo-bot-note>\nOpen items: {n}\n</momo-bot-note>");
        let older = [
            ConversationMessage::user(note(1)),
            ConversationMessage::user(note(2)),
        ];
        let text = brief(&older, None, true, 8_000);
        assert!(
            text.starts_with("<momo-bot-note>\nOpen items: 2\n</momo-bot-note>\n"),
            "{text}"
        );
        assert!(!text.contains("Open items: 1"), "{text}");
        assert!(text.contains("Person: hi 1\n") && text.contains("Person: hi 2\n"));
        assert!(!brief(&older, None, false, 8_000).contains("Open items"));
    }

    #[test]
    fn a_message_that_was_never_sent_is_no_part_of_the_account() {
        let mut notice = ConversationMessage::assistant("Stopped before Antigravity received it");
        notice.is_error = true;
        let older = [
            ConversationMessage::user("CANCELLED\n\n<momo-bot-note>\nSTALE\n</momo-bot-note>"),
            notice,
            ConversationMessage::user("Build the importer"),
            ConversationMessage::assistant("Built"),
        ];
        assert_eq!(
            brief(&older, Some("cancelled"), true, 8_000),
            "Person: Build the importer\nAnswered: Built\n"
        );
    }

    #[test]
    fn a_failed_move_says_what_happened_and_keeps_a_quota_code() {
        let (code, message) = Reason::Size.failed("no answer");
        assert_eq!(code, FAILED_CODE);
        assert!(message.contains("no answer") && message.contains("unchanged"));
        let (code, _) = Reason::Size.failed("RESOURCE_EXHAUSTED: Quota exceeded");
        assert_eq!(code, "account_quota_exhausted");
        let (code, message) = Reason::Media.failed("no answer");
        assert_eq!(
            (code.as_str(), message.as_str()),
            (super::super::media::RECOVERY_CODE, "no answer")
        );
    }
}
