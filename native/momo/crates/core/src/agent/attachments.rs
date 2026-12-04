use super::types::{AgentError, BackendId, TurnAttachment};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

pub(crate) fn validate(
    backend: BackendId,
    attachments: &[TurnAttachment],
) -> Result<(), AgentError> {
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

pub(crate) fn decoded(att: &TurnAttachment) -> Result<Vec<u8>, AgentError> {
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

pub(crate) fn image_block(att: &TurnAttachment) -> Value {
    json!({"type":"image", "data": att.data_base64, "mimeType":att.mime_type.trim().to_ascii_lowercase()})
}

pub(crate) fn content(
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

pub(crate) fn anthropic_image(att: &TurnAttachment) -> Value {
    json!({"type":"image", "source":{"type":"base64","media_type":att.mime_type.trim().to_ascii_lowercase(),"data":att.data_base64}})
}

#[cfg(test)]
pub(crate) fn pictures() -> Vec<TurnAttachment> {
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
fn validates_all_twenty_images_and_rejects_the_next() {
    let image = pictures().remove(0);
    let mut images = vec![image; 20];
    assert!(validate(BackendId::Omp, &images).is_ok());
    images.push(images[0].clone());
    assert!(validate(BackendId::Omp, &images).is_err());
}
