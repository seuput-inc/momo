//! Request-only image history. A provider that owns its own conversation cannot
//! have images removed by changing the local transcript.

use super::direct_api::{ConversationMessage, ConversationRole};
use crate::agent::attachments::{InlineMedia, MAX_IMAGES, decoded_len, is_image};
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
fn project(history: &[ConversationMessage], limit: InlineMedia) -> Cow<'_, [ConversationMessage]> {
    let mut users = history
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == ConversationRole::User);
    let Some((_, current)) = users.next() else {
        return Cow::Borrowed(history);
    };
    let mut used = InlineMedia::images(&current.attachments);
    let cutoff = users.find_map(|(index, message)| {
        let slot = message.attachments.iter().rposition(|item| {
            is_image(item) && item.data_base64.is_some() && !used.admit(decoded_len(item), limit)
        })?;
        Some((index, slot))
    });
    let Some((last, slot)) = cutoff else {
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
    fn long_history_keeps_recent_turns_and_their_order() {
        let history = vec![photos(3); 1000];
        let wire = for_request(&history);
        assert_eq!(wire.len(), history.len());
        assert_eq!(wire[994..], history[994..]);
        assert_eq!(wire[993].attachments[0].data_base64, None);
        assert_eq!(wire[993].attachments[1..], history[993].attachments[1..]);
        let kept = InlineMedia::images(wire.iter().flat_map(|m| &m.attachments));
        assert_eq!(kept.count, MAX_IMAGES);
        assert!(matches!(for_request(&wire), Cow::Borrowed(_)));
    }
}
