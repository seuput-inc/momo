use super::types::{AgentError, BackendId, ProviderCliKind, TurnAttachment};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, io::Cursor};

/// The bounded raster reader shared by reference images and Antigravity prompts.
pub(super) fn image_reader(bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, String> {
    const INVALID: &str = "Expected a PNG, JPEG or WebP image.";
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| INVALID)?;
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return Err(INVALID.into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader)
}

/// One prompt may combine a paste and several independent reports. Compare validated
/// base64 before any lossy conversion, never names or paths. A later turn needs its
/// own images again because the provider may have compacted away earlier ones.
#[derive(Clone, Default)]
pub struct InlineImageSet(HashSet<[u8; 32]>);

impl InlineImageSet {
    pub fn insert(&mut self, image: &TurnAttachment) -> bool {
        image
            .data_base64
            .as_deref()
            .is_none_or(|data| self.0.insert(Sha256::digest(data).into()))
    }
}

pub(super) fn is_image(item: &TurnAttachment) -> bool {
    item.mime_type
        .trim()
        .get(..6)
        .is_some_and(|mime| mime.eq_ignore_ascii_case("image/"))
}

/// Decoded inline images. A report, a batch of reports and an agy prompt share the same ceiling.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InlineMedia {
    pub count: usize,
    pub bytes: u64,
}

impl InlineMedia {
    pub const TURN_LIMIT: Self = Self {
        count: 6,
        bytes: 8 * 1024 * 1024,
    };

    pub fn images<'a>(images: impl IntoIterator<Item = &'a TurnAttachment>) -> Self {
        let mut total = Self::default();
        for image in images {
            if !is_image(image) || image.data_base64.is_none() {
                continue;
            }
            total.count += 1;
            total.bytes = total.bytes.saturating_add(decoded_len(image));
        }
        total
    }

    /// Inclusive count and decoded byte ceilings, for a single image or a whole turn.
    pub(super) fn fits_with(self, incoming: Self, limit: Self) -> bool {
        self.count
            .checked_add(incoming.count)
            .is_some_and(|n| n <= limit.count)
            && self
                .bytes
                .checked_add(incoming.bytes)
                .is_some_and(|n| n <= limit.bytes)
    }

    /// Reserve only a picture that fits, so a large file never crowds out a later small one.
    pub fn admit(&mut self, bytes: u64, limit: Self) -> bool {
        if !self.fits_with(Self { count: 1, bytes }, limit) {
            return false;
        }
        self.count += 1;
        self.bytes += bytes;
        true
    }
}

pub(super) const MAX_IMAGES: usize = 20;

pub fn validate(backend: BackendId, attachments: &[TurnAttachment]) -> Result<(), AgentError> {
    // Antigravity admits only a bounded subset to ACP and turns the rest into file references.
    let demotes = backend == BackendId::ProviderCli(ProviderCliKind::Antigravity);
    let mut images = 0;
    for att in attachments {
        let mime = att.mime_type.trim().to_ascii_lowercase();
        let image = matches!(
            mime.as_str(),
            "image/jpeg" | "image/png" | "image/webp" | "image/gif"
        );
        let text = matches!(backend, BackendId::DirectApi(_))
            && (mime.starts_with("text/") || mime == "application/json");
        if !image && !text {
            return Err(AgentError::UnsupportedCapability {
                backend,
                capability: format!("attachment:{mime}"),
            });
        }
        images += usize::from(image);
        if images > MAX_IMAGES && !demotes {
            return Err(AgentError::InvalidSpec {
                message: format!("At most {MAX_IMAGES} images may be attached"),
            });
        }
        if !(demotes && att.path.is_some() && att.data_base64.is_none()) {
            decoded(att)?;
        }
    }
    Ok(())
}

pub fn decoded(att: &TurnAttachment) -> Result<Vec<u8>, AgentError> {
    let data = att
        .data_base64
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidSpec {
            message: "Attachment requires inline base64 data".into(),
        })?;
    STANDARD.decode(data).map_err(|_| AgentError::InvalidSpec {
        message: format!(
            "Attachment `{}` contains malformed base64 payload",
            att.name
        ),
    })
}

/// Bytes `att`'s inline data comes to once decoded, read off its base64 length (no copy is made).
pub fn decoded_len(att: &TurnAttachment) -> u64 {
    let data = att.data_base64.as_deref().unwrap_or_default();
    super::journal::image_reference_len(data).map_or_else(
        || data.trim_end_matches('=').len() as u64 * 3 / 4,
        |n| n as u64,
    )
}

pub fn image_block(att: &TurnAttachment) -> Value {
    json!({"type":"image", "data": att.data_base64, "mimeType":att.mime_type.trim().to_ascii_lowercase()})
}

/// A user image as shown live and after a journal replay. Only the transcript needs the receipt.
pub fn transcript_image(att: TurnAttachment) -> Option<Value> {
    if !att.mime_type.starts_with("image/") {
        return None;
    }
    let data = att.data_base64?;
    let mut image = json!({"type":"image", "mimeType":att.mime_type});
    image["data"] = Value::String(data);
    if let Some(id) = att.client_message_id {
        image["clientMessageId"] = Value::String(id);
    }
    Some(image)
}

pub fn content(
    prompt: &str,
    attachments: &[TurnAttachment],
    image: impl Fn(&TurnAttachment) -> Value,
) -> Vec<Value> {
    let mut blocks = Vec::with_capacity(attachments.len() + 1);
    if !prompt.is_empty() || attachments.is_empty() {
        blocks.push(json!({"type":"text","text":prompt}));
    }
    blocks.extend(attachments.iter().map(image));
    blocks
}

pub fn anthropic_image(att: &TurnAttachment) -> Value {
    json!({"type":"image", "source":{"type":"base64","media_type":att.mime_type.trim().to_ascii_lowercase(),"data":att.data_base64}})
}

#[cfg(any(test, feature = "test-support"))]
pub fn pictures() -> Vec<TurnAttachment> {
    ["AQ==", "Ag=="]
        .into_iter()
        .map(|data| TurnAttachment {
            client_message_id: None,
            name: "image.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(data.into()),
            path: None,
        })
        .collect()
}

#[test]
fn decoded_len_matches_the_decoded_payload() {
    for raw in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0u8; 1000]] {
        let att = TurnAttachment {
            client_message_id: None,
            name: "image.png".into(),
            mime_type: "image/png".into(),
            data_base64: Some(STANDARD.encode(raw)),
            path: None,
        };
        assert_eq!(
            decoded_len(&att),
            decoded(&att).map_or(0, |d| d.len() as u64)
        );
    }
    assert_eq!(
        InlineMedia::images(&pictures()),
        InlineMedia { count: 2, bytes: 2 }
    );
}

#[test]
fn file_references_never_count_as_inline_media() {
    let mut images = pictures();
    images[0].path = Some("picture.png".into());
    images[0].data_base64 = None;
    assert_eq!(
        InlineMedia::images(&images),
        InlineMedia { count: 1, bytes: 1 }
    );
}

#[test]
fn validates_all_twenty_images_and_rejects_the_next() {
    let image = pictures().remove(0);
    let mut images = vec![image; 20];
    assert!(validate(BackendId::Omp, &images).is_ok());
    images.push(images[0].clone());
    assert!(validate(BackendId::Omp, &images).is_err());
}
