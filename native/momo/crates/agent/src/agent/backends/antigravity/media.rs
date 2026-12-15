//! agy resolves every image its conversation holds into each request and refuses a request whose inline media passes
//! 24 MiB (`mediaresolve: request inline media budget exceeded: request media exceeds limit 25165824`). The
//! conversation keeps its images, so once it is over the limit every later turn fails the same way. ACP cannot take
//! images out of a conversation: the chat goes on in a new agy conversation that gets the earlier messages as text,
//! each image as a short placeholder, and the current message (with its own images) goes there again.
//!
//! - Before a turn: a message whose own images pass the limit is not sent; one whose images would take the images Momo
//!   sent into the conversation past [`CONVERSATION_BUDGET`] goes to a new conversation at once.
//! - After agy refused a turn for its media: the turn goes on in a new conversation once; refused there too (or when
//!   the conversation held nothing but this message), it ends with [`REFUSED`].

use crate::agent::backends::direct_api::{ConversationMessage, ConversationRole};
use crate::agent::types::HistoryMessage;

const MIB: u64 = 1024 * 1024;
/// agy's limit on the inline media of one request.
pub(super) const REQUEST_LIMIT: u64 = 24 * MIB;
/// How much the images Momo sent into one agy conversation may come to before a message with more images goes on in a
/// new one: well under [`REQUEST_LIMIT`], leaving room for images agy's own tools add (screenshots, image files it
/// reads), which Momo does not see.
pub(super) const CONVERSATION_BUDGET: u64 = 16 * MIB;
/// The most text (UTF-8 bytes) of earlier messages a new conversation gets, newest first.
const HISTORY_BYTES: usize = 200_000;
/// The most of one earlier message a new conversation gets.
const MESSAGE_CHARS: usize = 8_000;

/// The code of a turn agy refused for its media; an error.
pub(super) const LIMIT_CODE: &str = "antigravity_media_limit";
/// The code of the notice that the chat went on in a new conversation; information.
pub(super) const CONTINUED_CODE: &str = "antigravity_media_continued_notice";

pub(super) const REFUSED: &str = "Antigravity could not take this message: the images in this request come to more \
     than the 24 MiB it takes in one request. Send fewer or smaller images.";
pub(super) const CONTINUED: &str = "Antigravity's conversation held more images than one request can carry (24 MiB), \
     so this chat goes on in a new Antigravity conversation that has the earlier messages as text. Images sent before \
     are no longer part of it.";

/// A message whose own images pass [`REQUEST_LIMIT`]: why it was not sent. The size is rounded up to a tenth of a MiB,
/// so a message just over the limit never reads as the limit itself.
pub(super) fn too_large(bytes: u64) -> String {
    let tenths = bytes.saturating_mul(10).div_ceil(MIB);
    format!(
        "This message's images come to {}.{} MiB, more than the 24 MiB Antigravity takes in one request, so it was not \
         sent. Send fewer or smaller images.",
        tenths / 10,
        tenths % 10
    )
}

/// Whether agy refused a request for its inline media, in an error's message or anywhere in its data (agy names
/// the cause in `data.message` or `data.details`).
pub(super) fn refused(message: &str, data: Option<&serde_json::Value>) -> bool {
    exceeded(message) || data.is_some_and(|data| exceeded(&data.to_string()))
}

fn exceeded(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("inline media budget exceeded") || text.contains("request media exceeds limit")
}

/// Whether a message with `incoming` bytes of images goes on in a new conversation before it is sent: the conversation
/// already holds images Momo sent, and together they pass [`CONVERSATION_BUDGET`].
pub(super) fn over_budget(held: u64, incoming: u64) -> bool {
    held > 0 && held.saturating_add(incoming) > CONVERSATION_BUDGET
}

/// What a new conversation is sent in place of `prompt`: the earlier messages as text, then the message itself.
/// `cut_off`: an attempt at this message had started (and may have acted) when agy refused it.
pub(super) fn continuation_prompt(
    earlier: &[ConversationMessage],
    prompt: &str,
    cut_off: bool,
) -> String {
    let (history, left_out) = text_history(earlier);
    let mut intro = String::from(
        "Continue this conversation seamlessly. It moved to a new conversation because the earlier one held more \
         images than one request can carry: those images are not available here, each is marked where it was.",
    );
    if left_out > 0 {
        intro.push_str(&format!(
            " The {left_out} oldest messages are not included."
        ));
    }
    intro.push_str(" Prior conversation history:\n");
    let prompt = if cut_off {
        format!(
            "[An attempt at this message was cut off after it had started. Steps it took may already have run: check \
             before repeating any.]\n\n{prompt}"
        )
    } else {
        prompt.to_owned()
    };
    crate::agent::types::format_history_prompt(&intro, &history, &prompt)
}

/// The newest earlier messages that fit [`HISTORY_BYTES`] as text, and how many with text were left out: the person's
/// messages with a placeholder per image, the answers without an envelope agy appended, Momo's own notices and tool
/// results left out.
fn text_history(earlier: &[ConversationMessage]) -> (Vec<HistoryMessage>, usize) {
    let mut kept = Vec::new();
    let mut used = 0;
    let mut texts = earlier.iter().rev().filter_map(as_text);
    for message in texts.by_ref() {
        used += message.content.len();
        if used > HISTORY_BYTES {
            kept.reverse();
            return (kept, 1 + texts.count());
        }
        kept.push(message);
    }
    kept.reverse();
    (kept, 0)
}

fn as_text(message: &ConversationMessage) -> Option<HistoryMessage> {
    let (role, mut text) = match message.role {
        ConversationRole::User => {
            let mut text = clip(message.content.trim());
            for image in &message.attachments {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("[image left out: {}]", image.name.trim()));
            }
            ("user", text)
        }
        ConversationRole::Assistant if !message.is_error => {
            let mut text = message.content.clone();
            super::clean_saved_reply(&mut text);
            let mut text = clip(text.trim());
            if text.is_empty() && !message.tool_calls.is_empty() {
                let names: Vec<&str> = message
                    .tool_calls
                    .iter()
                    .map(|call| call.name.as_str())
                    .collect();
                text = format!("[used tools: {}]", names.join(", "));
            }
            ("assistant", text)
        }
        _ => return None,
    };
    text.truncate(text.trim_end().len());
    (!text.is_empty()).then(|| HistoryMessage {
        role: role.to_owned(),
        content: text,
    })
}

fn clip(text: &str) -> String {
    match text.char_indices().nth(MESSAGE_CHARS) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::RecordedToolCall;
    use crate::agent::types::TurnAttachment;

    fn image(name: &str) -> TurnAttachment {
        TurnAttachment {
            name: name.into(),
            mime_type: "image/png".into(),
            data_base64: Some("iVBORw0KGgo=".into()),
            path: None,
        }
    }

    #[test]
    fn the_refusal_agy_reports_is_told_from_other_errors() {
        for refusal in [
            "agent executor error: generating and executing: resolving message[568] media: mediaresolve: request \
             inline media budget exceeded: request media exceeds limit 25165824",
            "MEDIARESOLVE: Request Inline Media Budget Exceeded",
            "request media exceeds limit 25165824 (-32603)",
        ] {
            assert!(exceeded(refusal), "{refusal}");
        }
        for other in [
            "RESOURCE_EXHAUSTED: Quota exceeded",
            "context window exceeds limit",
            "media type not supported",
        ] {
            assert!(!exceeded(other), "{other}");
        }
    }

    #[test]
    fn a_message_over_the_limit_never_reads_as_the_limit() {
        let size = |bytes| {
            let told = too_large(bytes);
            told["This message's images come to ".len()..told.find(" MiB,").unwrap()].to_owned()
        };
        assert_eq!(size(REQUEST_LIMIT + 1), "24.1");
        assert_eq!(size(REQUEST_LIMIT + MIB / 10), "24.1");
        assert_eq!(size(REQUEST_LIMIT + MIB / 10 + 1), "24.2");
        assert_eq!(size(25 * MIB), "25.0");
        assert_eq!(size(30 * MIB - 1), "30.0");
        assert!(!size(u64::MAX).is_empty(), "no overflow");
    }

    #[test]
    fn the_budget_counts_only_a_conversation_that_holds_images() {
        assert!(!over_budget(0, REQUEST_LIMIT));
        assert!(!over_budget(CONVERSATION_BUDGET - 10, 10));
        assert!(over_budget(CONVERSATION_BUDGET - 10, 11));
        assert!(over_budget(1, CONVERSATION_BUDGET));
        assert!(!over_budget(1, CONVERSATION_BUDGET - 1));
        assert!(over_budget(u64::MAX, u64::MAX));
    }

    /// Images become placeholders, the answers keep their text but never an envelope agy appended (#650), Momo's
    /// notices and tool results stay out, and the current message comes last.
    #[test]
    fn a_continuation_carries_text_and_placeholders_only() {
        let mut notice =
            ConversationMessage::assistant("Stopped before Antigravity received this message.");
        notice.is_error = true;
        let earlier = vec![
            ConversationMessage::user_with_attachments(
                "look at these",
                vec![image("a.png"), image("b.png")],
            ),
            ConversationMessage::assistant(
                "Both show a cat. NO_REPLYrestore user <USER_REQUEST>hidden",
            ),
            ConversationMessage::user_with_attachments("", vec![image("c.png")]),
            ConversationMessage::assistant_with_tools(
                String::new(),
                vec![RecordedToolCall {
                    call_id: "1".into(),
                    name: "read_file".into(),
                    arguments: serde_json::json!({}),
                }],
            ),
            ConversationMessage::tool_result("1", "read_file", "SECRET OUTPUT", false),
            notice,
        ];
        let prompt = continuation_prompt(&earlier, "and now?", false);
        assert!(
            prompt.contains(
                "User: look at these\n[image left out: a.png]\n[image left out: b.png]\n\
                 Assistant: Both show a cat. NO_REPLY\n\
                 User: [image left out: c.png]\n\
                 Assistant: [used tools: read_file]\n\nCurrent user message:\nand now?"
            ),
            "{prompt}"
        );
        for hidden in [
            "<USER_REQUEST>",
            "hidden",
            "SECRET OUTPUT",
            "Stopped before",
            "iVBOR",
        ] {
            assert!(!prompt.contains(hidden), "{hidden}: {prompt}");
        }
        assert!(!prompt.contains("oldest messages"), "{prompt}");
        assert_eq!(continuation_prompt(&[], "only", false), "only");
        let cut = continuation_prompt(&earlier, "and now?", true);
        assert!(
            cut.ends_with("check before repeating any.]\n\nand now?"),
            "{cut}"
        );
    }

    #[test]
    fn a_long_history_keeps_its_newest_messages_and_counts_the_rest() {
        let long = "x".repeat(MESSAGE_CHARS * 2);
        let earlier: Vec<_> = (0..60)
            .map(|i| ConversationMessage::user(format!("m{i} {long}")))
            .collect();
        let (history, left_out) = text_history(&earlier);
        assert!(
            history
                .iter()
                .all(|m| m.content.chars().count() == MESSAGE_CHARS + 1)
        );
        assert_eq!(history.len() + left_out, 60);
        assert!(history.iter().map(|m| m.content.len()).sum::<usize>() <= HISTORY_BYTES);
        assert!(history.last().unwrap().content.starts_with("m59 "));
        let prompt = continuation_prompt(&earlier, "now", false);
        assert!(prompt.contains(&format!("The {left_out} oldest messages are not included.")));
        assert!(prompt.len() < HISTORY_BYTES + 1_000);
    }
}
