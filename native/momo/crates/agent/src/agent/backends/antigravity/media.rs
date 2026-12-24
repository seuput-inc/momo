//! agy resolves every image its conversation holds into each request and refuses a request whose inline media passes
//! 24 MiB (`mediaresolve: request inline media budget exceeded: request media exceeds limit 25165824`). The
//! conversation can keep refusing every subsequent turn. ACP cannot selectively remove old images, and compaction
//! may retain recent attachments without reporting which ones. A continuation gets the earlier messages as text,
//! recent images within the same prompt budget, and a placeholder for each omitted image.
//!
//! - Before a turn: keep the same bounded set of images through recovery. Count these and their decoded bytes
//!   against the current conversation, continuing in text before either budget is exhausted.
//! - After agy refused a turn for its media: the turn goes on in a new conversation once; refused there too (or when
//!   the conversation held nothing but this message), it ends with [`REFUSED`].

use super::rollover::{self, Reason};
use crate::agent::attachments::{InlineImageSet, InlineMedia, decoded, decoded_len};
use crate::agent::backends::direct_api::{ConversationMessage, ConversationRole, excerpt};
use crate::agent::backends::image_budget::image_reference;
use crate::agent::journal::{JournalStore, image_reference_len};
use crate::agent::types::{self, AgentError, HistoryMessage, TurnAttachment, TurnInput};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::io::Write;

const MIB: u64 = 1024 * 1024;
/// agy's limit on the inline media of one request.
pub(super) const REQUEST_LIMIT: u64 = 24 * MIB;
/// How much the images Momo sent into one agy conversation may come to before a message with more images goes on in a
/// new one: well under [`REQUEST_LIMIT`], leaving room for images agy's own tools add (screenshots, image files it
/// reads), which Momo does not see.
pub(super) const CONVERSATION_BUDGET: u64 = 16 * MIB;
/// Keep the twelfth image slot free for agy's own tools.
const CONVERSATION_LIMIT: InlineMedia = InlineMedia {
    count: 11,
    bytes: CONVERSATION_BUDGET,
};
/// agy can silently cut the tail of a replay before the model sees it. Use the conservative
/// UTF-8 limit from stock's antigravity-cli/reconcile.ts (replayPrompt). This native ACP
/// client also reserves the session's appended instructions, which agy can count as input.
pub(super) const REPLAY_BYTES: usize = 150_000;
/// The most of one earlier message a new conversation gets.
const MESSAGE_CHARS: usize = 8_000;

/// The code of a turn agy refused for its media; an error.
pub(super) const LIMIT_CODE: &str = "antigravity_media_limit";
/// A continuation itself failed. Keep the underlying diagnostic for Details.
pub(super) const RECOVERY_CODE: &str = "antigravity_media_recovery_failed";
pub(super) const REFUSED: &str =
    "Antigravity couldn't take this request's images. Send fewer or smaller images.";

/// A screenshot's transport copy only. The ACP adapter runs outside omp, so stock's
/// Bun-based resizeImage cannot run here. Never rasterize animation or drop transparency.
fn smaller_image(bytes: &[u8]) -> Option<(image::ImageFormat, Vec<u8>)> {
    use image::{DynamicImage, ImageDecoder, ImageFormat, codecs::jpeg::JpegEncoder};
    const EDGE: u32 = 2048;
    let reader = crate::agent::attachments::image_reader(bytes).ok()?;
    let format = reader.format()?;
    // The generic reader returns only the first frame. Err on the side of keeping the original.
    if (format == ImageFormat::Png && bytes.windows(4).any(|chunk| chunk == b"acTL"))
        || (format == ImageFormat::WebP && bytes.windows(4).any(|chunk| chunk == b"ANIM"))
    {
        return None;
    }
    let mut decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    // Bound the working raster as well as the reader's allocations. A JPEG or WebP
    // already within our target size gains little from another lossy encoding.
    if decoder.total_bytes() > 80 * MIB || (format != ImageFormat::Png && width.max(height) <= EDGE)
    {
        return None;
    }
    let orientation = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(orientation);
    if width.max(height) > EDGE {
        picture = picture.resize(EDGE, EDGE, image::imageops::FilterType::Triangle);
    }
    let mut output = Vec::new();
    let transparent = picture.as_rgba8().map_or_else(
        || picture.color().has_alpha(),
        |rgba| rgba.pixels().any(|p| p[3] != 255),
    );
    let output_format = if transparent {
        picture
            .write_to(&mut std::io::Cursor::new(&mut output), ImageFormat::WebP)
            .ok()?;
        ImageFormat::WebP
    } else {
        JpegEncoder::new_with_quality(&mut output, 88)
            .encode_image(&picture.into_rgb8())
            .ok()?;
        ImageFormat::Jpeg
    };
    (output.len() < bytes.len()).then_some((output_format, output))
}

/// The old 24 MiB diagnostic still applies if even removing all file-backed images cannot help.
/// A smaller paste without a path gets a private file only if it does not fit inline.
pub(super) fn prepare(input: &mut TurnInput) -> Result<Vec<tempfile::TempPath>, AgentError> {
    let mut seen = InlineImageSet::default();
    input.attachments.retain(|image| seen.insert(image));

    // Choose the wire copies before checking even the hard limit. Bound the number
    // of raster decodes, and leave original bytes intact for every file fallback.
    let mut used = InlineMedia::default();
    let mut inline = Vec::new();
    let mut attempts = 0;
    for (index, image) in input.attachments.iter_mut().enumerate() {
        if used.count == InlineMedia::TURN_LIMIT.count {
            break;
        }
        let size = decoded_len(image);
        if size >= MIB && attempts < InlineMedia::TURN_LIMIT.count {
            attempts += 1;
            if let Some((format, data)) = smaller_image(&decoded(image)?)
                && used.admit(data.len() as u64, InlineMedia::TURN_LIMIT)
            {
                image.mime_type = format.to_mime_type().to_owned();
                image.data_base64 = Some(STANDARD.encode(data));
                inline.push(index);
                continue;
            }
        }
        if image.data_base64.is_some() && used.admit(size, InlineMedia::TURN_LIMIT) {
            inline.push(index);
        }
    }
    let inline_only = InlineMedia::images(input.attachments.iter().filter(|a| a.path.is_none()));
    if inline_only.bytes > REQUEST_LIMIT {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for (index, mut image) in std::mem::take(&mut input.attachments)
        .into_iter()
        .enumerate()
    {
        if inline.contains(&index) {
            input.attachments.push(image);
            continue;
        }
        if image.path.is_none() {
            let suffix = match image.mime_type.as_str() {
                "image/jpeg" => ".jpg",
                "image/webp" => ".webp",
                "image/gif" => ".gif",
                _ => ".png",
            };
            let mut file = tempfile::Builder::new().suffix(suffix).tempfile()?;
            file.write_all(&decoded(&image)?)?;
            image.path = Some(file.path().to_owned());
            files.push(file.into_temp_path());
        }
        input.prompt.push('\n');
        input
            .prompt
            .push_str(&image_reference(&image.name, image.path.as_deref()));
    }
    Ok(files)
}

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
    text.contains("inline media budget exceeded")
        || text.contains("request media exceeds limit")
        || crate::agent::context_window::image_limit(&text)
}

/// Only earlier turns can make opening another conversation useful.
pub(super) fn over_budget(held: InlineMedia, incoming: InlineMedia) -> bool {
    // A replay may have used only part of a legacy batch. Its whole-message
    // cursor overestimates held media, but a text turn adds none. A real
    // provider refusal still triggers the usual one-shot recovery.
    held.count > 0 && incoming.count > 0 && !held.fits_with(incoming, CONVERSATION_LIMIT)
}

pub(super) struct RecentImage {
    pub message: usize,
    slot: usize,
    pub image: TurnAttachment,
}

/// Whether the message at `at` never reached agy: Stop or a failed start came first, and the journal keeps the message
/// followed by that notice. No conversation held it, so none is told of it.
pub(super) fn unsent(messages: &[ConversationMessage], at: usize) -> bool {
    messages[at].role == ConversationRole::User
        && messages
            .get(at + 1)
            .is_some_and(crate::agent::journal::is_unsent_notice)
}

/// Reserve the current prompt first. Only copy a bounded suffix of the journal,
/// which can hold compact image references instead of inline bytes.
pub(super) fn recent_images(
    earlier: &[ConversationMessage],
    input: &TurnInput,
) -> Vec<RecentImage> {
    let mut used = InlineMedia::images(&input.attachments);
    let mut recent = Vec::new();
    'history: for (message, row) in earlier.iter().enumerate().rev() {
        if row.role != ConversationRole::User || unsent(earlier, message) {
            continue;
        }
        for (slot, image) in row.attachments.iter().enumerate().rev() {
            if image.data_base64.is_none() || !crate::agent::attachments::is_image(image) {
                continue;
            }
            if !used.admit(decoded_len(image), InlineMedia::TURN_LIMIT) {
                break 'history;
            }
            recent.push(RecentImage {
                message,
                slot,
                image: image.clone(),
            });
        }
    }
    recent
}

/// Resolve only the selected copies through the journal's verified reader. A missing
/// or corrupt blob falls back to the same text reference as a budget omission.
pub(super) fn restore_images(
    recent: &mut Vec<RecentImage>,
    store: Option<&JournalStore>,
    input: &TurnInput,
) {
    if recent.is_empty() {
        return;
    }
    let mut seen = InlineImageSet::default();
    for image in &input.attachments {
        seen.insert(image);
    }
    recent.retain_mut(|item| {
        let image = &mut item.image;
        if image
            .data_base64
            .as_deref()
            .and_then(image_reference_len)
            .is_some()
        {
            let Some(store) = store else { return false };
            let mut row =
                serde_json::json!({"content":[crate::agent::attachments::image_block(image)]});
            if store.expand_images(&mut row).is_err() {
                return false;
            }
            let Some(serde_json::Value::String(data)) = row
                .pointer_mut("/content/0/data")
                .map(serde_json::Value::take)
            else {
                return false;
            };
            image.data_base64 = Some(data);
        }
        crate::agent::attachments::validate(
            super::BackendId::ProviderCli(super::ProviderCliKind::Antigravity),
            std::slice::from_ref(image),
        )
        .is_ok()
            && seen.insert(image)
    });
    // Prefer the newest occurrence of a duplicate, then restore journal order.
    recent.reverse();
}

/// Only history may shrink. Even when a message alone exceeds the replay budget, send it as typed.
fn history_budget(limit: usize, intro: &str, prompt: &str) -> usize {
    limit.saturating_sub(intro.len() + types::CURRENT_MESSAGE.len() + prompt.len())
}

pub(super) fn account_handoff_prompt(
    earlier: Vec<HistoryMessage>,
    prompt: &str,
    limit: usize,
) -> String {
    let budget = history_budget(limit, types::ACCOUNT_SWITCH_INTRO, prompt);
    let messages = earlier
        .into_iter()
        .rev()
        .filter(|m| !m.content.trim().is_empty());
    let (history, _, _) = history_window(messages.enumerate(), budget);
    types::format_history_handoff_prompt(&history, prompt)
}

/// Why a chat goes on in a new conversation, and what the person asked it to keep.
#[derive(Clone, Copy)]
pub(super) struct Carry<'a> {
    pub reason: Reason,
    pub focus: Option<&'a str>,
}

/// `facts`: whole sentences and lines that stand between the count of what is left out and the history.
fn intro(carry: Carry<'_>, left_out: usize, facts: &str) -> String {
    let mut intro = format!(
        "Continue this conversation seamlessly. It moved to a new conversation because {}. Earlier images marked as \
         attached follow the current message’s images.",
        carry.reason.words()
    );
    if left_out > 0 {
        intro.push_str(&format!(
            " The {left_out} oldest messages are not included."
        ));
    }
    intro.push_str(facts);
    if !facts.ends_with('\n') {
        intro.push(' ');
    }
    intro.push_str("Prior conversation history:\n");
    intro
}

/// What a new conversation is sent in place of `prompt`: an account of the messages that do not fit, the newest
/// earlier ones as text, then the message itself.
/// `cut_off`: an attempt at this message had started (and may have acted) when agy refused it.
pub(super) fn continuation_prompt(
    carry: Carry<'_>,
    earlier: &[ConversationMessage],
    recent: &mut Vec<RecentImage>,
    prompt: &str,
    cut_off: bool,
    limit: usize,
) -> String {
    let prompt = if cut_off {
        format!(
            "[An attempt at this message was cut off after it had started. Steps it took may already have run: check \
             before repeating any.]\n\n{prompt}"
        )
    } else {
        prompt.to_owned()
    };
    let bare = history_budget(limit, &intro(carry, earlier.len(), ""), &prompt);
    // Facts never crowd out the conversation itself.
    let mut facts = String::new();
    for fact in [
        rollover::files_line(earlier),
        carry.focus.map(rollover::focus_line),
    ]
    .into_iter()
    .flatten()
    {
        if facts.len() + fact.len() <= bare / 4 {
            facts.push_str(&fact);
        }
    }
    // Reserve even the longest possible omission notice before selecting any messages.
    let budget = history_budget(limit, &intro(carry, earlier.len(), &facts), &prompt);
    if budget == 0 {
        recent.clear();
        return prompt;
    }
    let (mut history, mut left_out, mut first) = text_history(earlier, recent, budget);
    if left_out > 0 {
        const HEAD: &str = "\nWhat the messages left out said, shortened:\n";
        let room = rollover::brief_room(budget);
        let account = |history: &[HistoryMessage], first: usize| {
            rollover::brief(
                &earlier[..first.min(earlier.len())],
                carry.focus,
                !history.iter().any(|m| rollover::has_bot_note(&m.content)),
                room.saturating_sub(HEAD.len()),
            )
        };
        let mut brief = account(&history, first);
        let taken: usize = history
            .iter()
            .map(|m| m.framing_bytes() + m.content.trim().len())
            .sum();
        // It takes the place of whole messages only where the room they leave is too small for it.
        if taken + HEAD.len() + brief.len() > budget {
            (history, left_out, first) = text_history(earlier, recent, budget - room);
            brief = account(&history, first);
        }
        if !brief.is_empty() {
            facts.push_str(HEAD);
            facts.push_str(&brief);
        }
    }
    // Do not send pictures detached from the messages that describe them.
    recent.retain(|item| item.message >= first);
    types::format_history_prompt(&intro(carry, left_out, &facts), &history, &prompt)
}

/// A person's message without the note Momo put after a bot's, or the progress mail and receipts around it.
pub(super) fn said(text: &str) -> String {
    let text = text
        .rsplit_once("\n\n<momo-bot-note>\n")
        .filter(|(_, note)| note.trim_end().ends_with("</momo-bot-note>"))
        .map_or(text, |(body, _)| body);
    clip_user(text.trim(), true)
}

/// The newest earlier messages that fit as text, and how many with text were left out: the person's
/// messages with a placeholder per image, the answers without an envelope agy appended, Momo's own notices, messages
/// that were never sent and tool results left out.
fn text_history(
    earlier: &[ConversationMessage],
    recent: &[RecentImage],
    budget: usize,
) -> (Vec<HistoryMessage>, usize, usize) {
    let window = |compact| {
        history_window(
            earlier.iter().enumerate().rev().filter_map(|(index, m)| {
                if unsent(earlier, index) {
                    return None;
                }
                as_text(m, compact, index, recent).map(|text| (index, text))
            }),
            budget,
        )
    };
    let first = window(false);
    // Even many short progress reports can push a decision out of the overall history budget.
    if first.1 > 0 && earlier.iter().any(|m| m.content.contains("[momo-mail:")) {
        window(true)
    } else {
        first
    }
}

/// Take whole lines newest first. Only shorten a line to fit if even the newest one is too large.
fn history_window(
    mut texts: impl Iterator<Item = (usize, HistoryMessage)>,
    mut remaining: usize,
) -> (Vec<HistoryMessage>, usize, usize) {
    let mut kept = Vec::new();
    let mut first = usize::MAX;
    for (index, mut message) in texts.by_ref() {
        let framing = message.framing_bytes();
        let body = message.content.trim();
        let bytes = framing + body.len();
        if bytes > remaining {
            // Leave space for the excerpt marker and readable text on both sides.
            if kept.is_empty() && remaining >= framing + 64 {
                message.content = excerpt(body, remaining - framing);
                kept.push(message);
                return (kept, texts.count(), index);
            }
            kept.reverse();
            return (kept, 1 + texts.count(), first);
        }
        first = index;
        remaining -= bytes;
        kept.push(message);
    }
    kept.reverse();
    (kept, 0, first)
}

fn as_text(
    message: &ConversationMessage,
    compact: bool,
    index: usize,
    recent: &[RecentImage],
) -> Option<HistoryMessage> {
    let (role, mut text) = match message.role {
        ConversationRole::User => {
            let mut text = clip_user(message.content.trim(), compact);
            for (slot, image) in message.attachments.iter().enumerate() {
                if !text.is_empty() {
                    text.push('\n');
                }
                if recent
                    .iter()
                    .any(|item| (item.message, item.slot) == (index, slot))
                {
                    text.push_str(&format!("[earlier image attached: {}]", image.name.trim()));
                } else {
                    text.push_str(&image_reference(&image.name, image.path.as_deref()));
                }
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

/// Older journals can contain a whole batch ahead of one prompt. Remove complete
/// low-priority envelopes first, keeping verdicts, file references and the actual request.
fn clip_user(text: &str, compact: bool) -> String {
    if !text.contains("[momo-mail:")
        || (!compact && text.char_indices().nth(MESSAGE_CHARS).is_none())
    {
        return clip(text);
    }
    let mut kept = String::new();
    let mut rest = text;
    while let Some((before, mail)) = rest.split_once("<momo-mail ") {
        kept.push_str(before);
        let Some((body, after)) = mail.split_once("</momo-mail>") else {
            kept.push_str("<momo-mail ");
            rest = mail;
            break;
        };
        let header = body.lines().next().unwrap_or_default();
        if (header.contains(" kind=\"progress\"") || header.contains(" kind=\"note\""))
            && !crate::agent::journal::review_verdict(body)
        {
            for line in body.lines().filter(|s| s.starts_with("Attached: ")) {
                kept.push_str(line);
                kept.push('\n');
            }
        } else {
            kept.push_str("<momo-mail ");
            kept.push_str(body);
            kept.push_str("</momo-mail>");
        }
        rest = after;
    }
    kept.push_str(rest);
    // Receipts have already served their purpose in the journal.
    let kept = kept
        .lines()
        .filter(|s| !s.starts_with("[momo-mail:") && !s.starts_with("[/momo-mail:"))
        .collect::<Vec<_>>()
        .join("\n");
    clip(kept.trim())
}

fn clip(text: &str) -> String {
    let half = MESSAGE_CHARS / 2;
    let mut chars = text.char_indices();
    if let Some((head, _)) = chars.nth(half)
        && let Some((tail, _)) = chars.nth_back(half - 1)
    {
        return format!("{}…{}", &text[..head], &text[tail..]);
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::RecordedToolCall;
    const MEDIA: Carry<'static> = Carry {
        reason: Reason::Media,
        focus: None,
    };

    fn continuation_prompt(
        earlier: &[ConversationMessage],
        prompt: &str,
        cut_off: bool,
        limit: usize,
    ) -> String {
        super::continuation_prompt(MEDIA, earlier, &mut Vec::new(), prompt, cut_off, limit)
    }

    fn image(name: &str) -> TurnAttachment {
        TurnAttachment {
            client_message_id: None,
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
            "HTTP 400 INVALID_ARGUMENT: Too many images in the request",
            "400 Bad Request: The number of images exceeds the maximum allowed",
            "INVALID_ARGUMENT: Request contains more images than allowed",
            "HTTP 400: inline media size exceeds limit",
            "400 INVALID_ARGUMENT: request contains more than 16 images",
            "Bad Request: at most 10 images are supported per request",
            "HTTP 400: inline_data size exceeds 20971520 bytes",
            "HTTP 400: The maximum number of images per request is 16",
        ] {
            assert!(exceeded(refusal), "{refusal}");
        }
        for other in [
            "RESOURCE_EXHAUSTED: Quota exceeded",
            "context window exceeds limit",
            "media type not supported",
            "HTTP 400: request payload size exceeds the limit",
            "HTTP 400: invalid image format",
            "429 image generation quota exceeded",
            "429: maximum number of images per day exceeded",
            "HTTP 400: too many tokens in a request with images",
        ] {
            assert!(!exceeded(other), "{other}");
        }
    }

    #[test]
    fn mail_batch_demotes_a_large_file_and_makes_excess_pastes_readable() {
        let mut input = TurnInput::text("check");
        let mut large = image("large.png");
        large.path = Some("shots/large.png".into());
        large.data_base64 = Some("AAAA".repeat((InlineMedia::TURN_LIMIT.bytes / 3 + 1) as usize));
        input.attachments.push(large);
        input.attachments.extend((0..7).map(|i| {
            let mut paste = image("paste.png");
            paste.data_base64 = Some(STANDARD.encode([i]));
            paste
        }));
        let files = prepare(&mut input).unwrap();
        assert_eq!(input.attachments.len(), 6);
        assert!(
            input
                .prompt
                .contains("[image left out: large.png (shots/large.png)]")
        );
        assert_eq!(files.len(), 1);
        assert!(input.prompt.contains(&files[0].display().to_string()));
        assert_eq!(std::fs::read(&files[0]).unwrap(), [6]);
        let first = input.clone();
        assert!(prepare(&mut input).unwrap().is_empty());
        assert_eq!(
            input, first,
            "a repeated attempt must not duplicate references"
        );
    }

    #[test]
    fn repeated_images_do_not_crowd_out_distinct_attachments() {
        let mut input = TurnInput::text("compare");
        let mut other = image("different.png");
        other.data_base64 = Some("Yg==".into());
        let first = image("original.png");
        input.attachments.push(first.clone());
        input.attachments.extend(vec![image("copy.png"); 6]);
        input.attachments.push(other.clone());
        let files = prepare(&mut input).unwrap();
        assert!(files.is_empty());
        assert_eq!(input.attachments, [first, other]);
    }

    #[test]
    fn compression_keeps_transparency_and_rejects_a_larger_encoding() {
        use image::{ImageFormat, Rgba, RgbaImage};
        let png = |size, alpha| {
            let mut bytes = std::io::Cursor::new(Vec::new());
            RgbaImage::from_pixel(size, size, Rgba([30, 60, 90, alpha]))
                .write_to(&mut bytes, ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        };
        let (format, bytes) = smaller_image(&png(256, 127)).unwrap();
        assert_eq!(format, ImageFormat::WebP);
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
        assert_eq!(decoded.get_pixel(1, 1)[3], 127);
        assert!(smaller_image(&png(1, 255)).is_none());
    }

    #[test]
    fn broken_and_unsupported_pictures_keep_their_bytes_and_mime() {
        let mut input = TurnInput::text("check");
        for (mime, prefix) in [
            ("image/png", &b"\x89PNG\r\n\x1a\n"[..]),
            ("image/gif", b"GIF89a"),
        ] {
            let mut bytes = prefix.to_vec();
            bytes.resize(MIB as usize, 0);
            let mut picture = image("original");
            picture.mime_type = mime.into();
            picture.data_base64 = Some(STANDARD.encode(bytes));
            input.attachments.push(picture);
        }
        let original = input.clone();
        assert!(prepare(&mut input).unwrap().is_empty());
        assert!(input == original);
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
        let over_budget = |held, incoming| {
            super::over_budget(
                InlineMedia {
                    count: usize::from(held > 0),
                    bytes: held,
                },
                InlineMedia {
                    count: 1,
                    bytes: incoming,
                },
            )
        };
        assert!(!over_budget(0, REQUEST_LIMIT));
        assert!(!over_budget(CONVERSATION_BUDGET - 10, 10));
        assert!(over_budget(CONVERSATION_BUDGET - 10, 11));
        assert!(over_budget(1, CONVERSATION_BUDGET));
        assert!(!over_budget(1, CONVERSATION_BUDGET - 1));
        assert!(over_budget(u64::MAX, u64::MAX));
        assert!(!super::over_budget(
            InlineMedia {
                count: 12,
                bytes: CONVERSATION_BUDGET + 1
            },
            InlineMedia::default(),
        ));
    }

    #[test]
    fn replay_reserves_current_bytes_and_keeps_sources_intact() {
        let mut current = TurnInput::text("compare");
        let mut photo = image("current.png");
        photo.data_base64 =
            Some(STANDARD.encode(vec![0; InlineMedia::TURN_LIMIT.bytes as usize - 8]));
        current.attachments.push(photo);
        let history = [ConversationMessage::user_with_attachments(
            "earlier",
            vec![image("first.png"), image("second.png")],
        )];
        let mut recent = recent_images(&history, &current);
        restore_images(&mut recent, None, &current);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].image.name, "second.png");
        assert_eq!(
            InlineMedia::images(current.attachments.iter().chain([&recent[0].image])).bytes,
            InlineMedia::TURN_LIMIT.bytes
        );
        let prompt = super::continuation_prompt(
            MEDIA,
            &history,
            &mut recent,
            "compare",
            false,
            REPLAY_BYTES,
        );
        assert!(prompt.contains("[image left out: first.png]"));
        assert!(prompt.contains("[earlier image attached: second.png]"));
        assert_eq!(
            history[0].attachments,
            [image("first.png"), image("second.png")]
        );
        assert_eq!(
            super::continuation_prompt(MEDIA, &history, &mut recent, "compare", false, 1),
            "compare"
        );
        assert!(recent.is_empty());
    }

    #[test]
    fn replay_skips_unsent_duplicates_and_unavailable_images() {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path().to_owned());
        let mut missing = image("missing.png");
        missing.data_base64 = Some(format!("momo-image:sha256:{}:4:1", "0".repeat(64)));
        let mut unsent = image("unsent.png");
        unsent.data_base64 = Some("YQ==".into());
        let mut notice = ConversationMessage::assistant("not sent");
        notice.is_error = true;
        let history = [
            ConversationMessage::user_with_attachments("prior", vec![image("copy.png"), missing]),
            ConversationMessage::user_with_attachments("later", vec![unsent]),
            notice,
        ];
        let mut input = TurnInput::text("now");
        input.attachments.push(image("current.png"));
        let mut recent = recent_images(&history, &input);
        restore_images(&mut recent, Some(&store), &input);
        assert!(recent.is_empty());
    }

    #[test]
    fn the_twelfth_image_starts_a_continuation_without_changing_the_source() {
        let mut picture = image("  shot.png ");
        picture.path = Some("shots/shot.png".into());
        let held = vec![picture; 10];
        let incoming = crate::agent::attachments::pictures();
        assert!(!over_budget(
            InlineMedia::images(&held),
            InlineMedia::images(&incoming[..1])
        ));
        assert!(over_budget(
            InlineMedia::images(&held),
            InlineMedia::images(&incoming)
        ));
        let earlier = [ConversationMessage::user_with_attachments(
            "compare",
            held.clone(),
        )];
        let text = continuation_prompt(&earlier, "next", false, REPLAY_BYTES);
        assert_eq!(
            text.matches("[image left out: shot.png (shots/shot.png)]")
                .count(),
            10
        );
        assert!(!text.contains("iVBOR"));
        assert_eq!(earlier[0].attachments, held);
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
        let prompt = continuation_prompt(&earlier, "and now?", false, REPLAY_BYTES);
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
        assert_eq!(
            continuation_prompt(&[], "only", false, REPLAY_BYTES),
            "only"
        );
        let cut = continuation_prompt(&earlier, "and now?", true, REPLAY_BYTES);
        assert!(
            cut.ends_with("check before repeating any.]\n\nand now?"),
            "{cut}"
        );
    }

    #[test]
    fn mail_batch_history_keeps_decisions_after_a_long_progress_report() {
        let batch = format!(
            "[momo-mail:1]\n<momo-mail from=\"kid\" kind=\"progress\">\n{}\n</momo-mail>\n\n[momo-mail:2]\n<momo-mail from=\"kid\" kind=\"done\">\nAPPROVE final answer\n</momo-mail>",
            "old".repeat(MESSAGE_CHARS)
        );
        let prompt = continuation_prompt(
            &[ConversationMessage::user(batch)],
            "now",
            false,
            REPLAY_BYTES,
        );
        assert!(prompt.contains("APPROVE final answer"));
        assert!(prompt.len() < MESSAGE_CHARS + 1_000);
    }

    #[test]
    fn mail_batch_history_sheds_quiet_mail_before_evicting_the_latest_review() {
        let mut earlier = vec![ConversationMessage::user(
            "[momo-mail:r]\n<momo-mail from=\"a\" kind=\"note\">\nCHANGES_REQUESTED\n</momo-mail>",
        )];
        earlier.extend((0..40).map(|_| {
            ConversationMessage::user(format!(
                "[momo-mail:p]\n<momo-mail from=\"b\" kind=\"progress\">\n{}\n</momo-mail>\n\nnext",
                "busy".repeat(1_500)
            ))
        }));
        let prompt = continuation_prompt(&earlier, "last", false, REPLAY_BYTES);
        assert!(prompt.contains("CHANGES_REQUESTED"));
        assert!(!prompt.contains("busy"));
        assert_eq!(prompt.matches("next").count(), 40);
    }

    #[test]
    fn agy_account_handoff_budgets_the_same_layout_as_other_cli_backends() {
        let history = vec![
            HistoryMessage {
                role: "user".into(),
                content: "한".repeat(60_000),
            },
            HistoryMessage {
                role: "assistant".into(),
                content: "마지막 답변📎".into(),
            },
        ];
        let current = "  첨부파일에 vcard.vcf 이거는 뭐야?\n";
        let full = types::format_history_handoff_prompt(&history, current);
        assert!(full.ends_with(&format!("\nCurrent user message:\n{current}")));
        let recent = types::format_history_handoff_prompt(&history[1..], current);
        assert_eq!(
            account_handoff_prompt(history, current, REPLAY_BYTES),
            recent
        );
    }

    #[test]
    fn agy_media_handoff_counts_labels_and_reserves_the_current_message() {
        let mut earlier = vec![ConversationMessage::user("oldest")];
        earlier.extend((0..12_000).map(|_| ConversationMessage::assistant("ok")));
        earlier.push(ConversationMessage::user("문서 확인"));
        earlier.push(ConversationMessage::assistant("마지막 답변📎"));
        let current = format!("  {}\n ", "한글🙂".repeat(400));
        let prompt = continuation_prompt(&earlier, &current, true, REPLAY_BYTES);
        assert!(prompt.len() <= 150_000, "sent {} bytes", prompt.len());
        assert!(!prompt.contains("User: oldest"));
        assert!(prompt.contains("User: 문서 확인\nAssistant: 마지막 답변📎\n"));
        assert!(prompt.ends_with(&format!("check before repeating any.]\n\n{current}")));
    }

    #[test]
    fn agy_media_handoff_shortens_only_overlong_history_at_utf8_boundaries() {
        for padding in 0..7 {
            let earlier = [ConversationMessage::assistant(format!(
                "시작{}{}끝",
                "x".repeat(padding),
                "한🙂".repeat(4_000)
            ))];
            let current = format!("{}질문📎", "한".repeat(49_000));
            let prompt = continuation_prompt(&earlier, &current, false, REPLAY_BYTES);
            assert!(prompt.len() <= 150_000, "sent {} bytes", prompt.len());
            assert!(prompt.contains("Assistant: 시작"));
            assert!(prompt.ends_with(&format!("끝\n\nCurrent user message:\n{current}")));
            let current = "질문📎".repeat(20_000);
            assert_eq!(
                continuation_prompt(&earlier, &current, false, REPLAY_BYTES),
                current
            );
        }
    }

    #[test]
    fn a_long_history_keeps_its_newest_messages_and_counts_the_rest() {
        let long = "x".repeat(MESSAGE_CHARS * 2);
        let earlier: Vec<_> = (0..60)
            .map(|i| ConversationMessage::user(format!("m{i} {long}")))
            .collect();
        let (history, left_out, _) = text_history(&earlier, &[], REPLAY_BYTES);
        assert!(
            history
                .iter()
                .all(|m| m.content.chars().count() == MESSAGE_CHARS + 1)
        );
        assert_eq!(history.len() + left_out, 60);
        assert!(history.iter().map(|m| m.content.len()).sum::<usize>() <= REPLAY_BYTES);
        assert!(history.last().unwrap().content.starts_with("m59 "));
        let prompt = continuation_prompt(&earlier, "now", false, REPLAY_BYTES);
        assert!(prompt.contains("oldest messages are not included."));
        assert!(prompt.len() <= REPLAY_BYTES);
        // What the account takes comes off the oldest whole messages, never the newest.
        assert!(prompt.contains("\nPerson: m0 xxx") && prompt.contains("\nUser: m59 xxx"));
        assert!(!prompt.contains("\nPerson: m59 "));
    }

    #[test]
    fn a_focus_leads_even_where_every_message_fits() {
        let earlier = [
            ConversationMessage::user("one"),
            ConversationMessage::assistant("two"),
        ];
        let carry = Carry {
            reason: Reason::Pending,
            focus: Some("the API names"),
        };
        let mut none = Vec::new();
        let prompt =
            super::continuation_prompt(carry, &earlier, &mut none, "go", false, REPLAY_BYTES);
        assert!(
            prompt.contains(" The person asked to keep this above all: the API names\n"),
            "{prompt}"
        );
        assert!(
            prompt.ends_with("history:\nUser: one\nAssistant: two\n\nCurrent user message:\ngo")
        );
        assert!(!prompt.contains("left out"), "{prompt}");
    }
}
