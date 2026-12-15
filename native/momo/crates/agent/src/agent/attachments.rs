use super::types::{AgentError, BackendId, TurnAttachment};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub fn validate(backend: BackendId, attachments: &[TurnAttachment]) -> Result<(), AgentError> {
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
        if images > 20 {
            return Err(AgentError::InvalidSpec {
                message: "At most 20 images may be attached".into(),
            });
        }
        decoded(att)?;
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
    data.trim_end_matches('=').len() as u64 * 3 / 4
}

/// What `attachments` come to once decoded ([`decoded_len`]).
pub fn decoded_total<'a>(attachments: impl IntoIterator<Item = &'a TurnAttachment>) -> u64 {
    attachments.into_iter().map(decoded_len).sum()
}

pub fn image_block(att: &TurnAttachment) -> Value {
    json!({"type":"image", "data": att.data_base64, "mimeType":att.mime_type.trim().to_ascii_lowercase()})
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
    assert_eq!(decoded_total(&pictures()), 2);
}

#[test]
fn validates_all_twenty_images_and_rejects_the_next() {
    let image = pictures().remove(0);
    let mut images = vec![image; 20];
    assert!(validate(BackendId::Omp, &images).is_ok());
    images.push(images[0].clone());
    assert!(validate(BackendId::Omp, &images).is_err());
}
