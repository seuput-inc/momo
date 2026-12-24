//! Request-only image history. A provider that owns its own conversation cannot
//! have images removed by changing the local transcript.

use super::direct_api::{ConversationMessage, ConversationRole};
use crate::agent::attachments::{InlineMedia, MAX_IMAGES, decoded_len, is_image};
use crate::agent::types::TurnAttachment;
use std::borrow::Cow;
use std::path::Path;

// Match attachment validation. 12 MiB decoded leaves the base64 portion of
// the request around 16 MiB, separate from the model's text context budget.
const REQUEST: InlineMedia = InlineMedia {
    count: MAX_IMAGES,
    bytes: 12 * 1024 * 1024,
};

/// Only a backend that already exposes local file references supplies a path.
pub(super) fn image_reference(name: &str, path: Option<&Path>) -> String {
    let name = name.trim();
    match path {
        Some(path) => format!("[image left out: {name} ({})]", path.display()),
        None => format!("[image left out: {name}]"),
    }
}

pub(super) fn for_request(history: &[ConversationMessage]) -> Cow<'_, [ConversationMessage]> {
    project(history, REQUEST)
}

/// Keep a contiguous suffix of images in their original positions, including
/// the entire latest user message even if it exceeds the soft byte budget.
/// Later tool calls and results do not change which message that is.
///
/// Leaving an image out changes a message the provider has cached and everything
/// after it. So a full budget is emptied to half at once, and the next images fit
/// without touching it. The same history always leaves out the same ones.
fn project(history: &[ConversationMessage], limit: InlineMedia) -> Cow<'_, [ConversationMessage]> {
    let half = InlineMedia {
        count: limit.count / 2,
        bytes: limit.bytes / 2,
    };
    // Every inline image so far, and how many of the oldest are left out.
    let mut images = Vec::new();
    let mut out = 0;
    let mut used = InlineMedia::default();
    let inline = |item: &TurnAttachment| is_image(item) && item.data_base64.is_some();
    for (index, message) in history.iter().enumerate() {
        if message.role != ConversationRole::User {
            continue;
        }
        let earlier = images.len();
        for (slot, item) in message.attachments.iter().enumerate() {
            if inline(item) {
                let bytes = decoded_len(item);
                images.push((index, slot, bytes));
                used.count += 1;
                used.bytes = used.bytes.saturating_add(bytes);
            }
        }
        let within = |used: InlineMedia, limit: InlineMedia| {
            used.count <= limit.count && used.bytes <= limit.bytes
        };
        if within(used, limit) {
            continue;
        }
        while out < earlier && !within(used, half) {
            used.count -= 1;
            used.bytes = used.bytes.saturating_sub(images[out].2);
            out += 1;
        }
    }
    let Some(&(last, slot, _)) = out.checked_sub(1).map(|at| &images[at]) else {
        return Cow::Borrowed(history);
    };

    // Drop each old payload from the copy before moving to the next message.
    // No request ever mutates a source attachment or writes to the journal.
    let mut wire = Vec::with_capacity(history.len());
    for (index, message) in history[..=last].iter().enumerate() {
        let mut copy = message.clone();
        if copy.role == ConversationRole::User {
            let end = if index == last {
                slot + 1
            } else {
                copy.attachments.len()
            };
            for item in &mut copy.attachments[..end] {
                if is_image(item) {
                    item.data_base64 = None;
                }
            }
        }
        wire.push(copy);
    }
    wire.extend_from_slice(&history[last + 1..]);
    Cow::Owned(wire)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::attachments::pictures;

    fn photos(count: usize) -> ConversationMessage {
        ConversationMessage::user_with_attachments("look", vec![pictures().remove(0); count])
    }

    #[test]
    fn zero_below_and_exact_limits_borrow_the_original_history() {
        assert!(matches!(for_request(&[]), Cow::Borrowed(_)));
        for count in [0, 1, MAX_IMAGES - 1, MAX_IMAGES] {
            let history = [photos(count), ConversationMessage::user("next")];
            assert!(matches!(for_request(&history), Cow::Borrowed(_)));
        }
        let history = [photos(2), photos(2)];
        assert!(matches!(
            project(&history, InlineMedia { count: 4, bytes: 4 }),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn byte_limit_keeps_the_newest_suffix_and_never_trims_current_images() {
        let mut earlier = photos(2);
        earlier.attachments[1].data_base64 = Some("YWJjZA==".into());
        let history = [
            earlier,
            photos(1),
            photos(2),
            ConversationMessage::assistant("processing"),
            ConversationMessage::tool_result("id", "tool", "output", false),
        ];
        let wire = project(
            &history,
            InlineMedia {
                count: 20,
                bytes: 6,
            },
        );
        assert!(wire[0].attachments.iter().all(|a| a.data_base64.is_none()));
        assert_eq!(wire[1..], history[1..]);
        let wire = project(
            &history,
            InlineMedia {
                count: 20,
                bytes: 1,
            },
        );
        assert_eq!(wire[1].attachments[0].data_base64, None);
        assert_eq!(wire[2..], history[2..]);
        assert_eq!(
            history[0].attachments[1].data_base64.as_deref(),
            Some("YWJjZA==")
        );
    }

    #[test]
    fn long_history_keeps_recent_turns_and_changes_what_was_sent_only_now_and_then() {
        let history = vec![photos(3); 1000];
        let wire = for_request(&history);
        assert_eq!(wire.len(), history.len());
        assert_eq!(wire[997..], history[997..]);
        assert!(matches!(for_request(&wire), Cow::Borrowed(_)));
        let left_out = |history: &[ConversationMessage]| {
            let wire = for_request(history);
            let kept = InlineMedia::images(wire.iter().flat_map(|m| &m.attachments)).count;
            assert!((MAX_IMAGES / 2..=MAX_IMAGES).contains(&kept));
            history.len() * 3 - kept
        };
        let mut changes = 0;
        for len in 900..1000 {
            let (before, after) = (left_out(&history[..len]), left_out(&history[..=len]));
            assert!(before <= after);
            changes += usize::from(before < after);
        }
        assert_eq!(changes, 25);
    }
}
