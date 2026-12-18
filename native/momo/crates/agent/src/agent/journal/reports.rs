//! The journal answers for the delivery. The report body can be shared by a
//! pending conversation, its permanent id, and later provider conversations.
use super::*;

const HELD: &str = "momo-receipt:";

pub(super) fn pack(root: &Path, entry: &mut JournalEntry) -> Result<(), AgentError> {
    let JournalEntry::Metadata { key, value, .. } = entry else {
        return Ok(());
    };
    if !key.starts_with("momo-mail:") {
        return Ok(());
    }
    let Ok(mut mail) = serde_json::from_str::<SessionMail>(value) else {
        return Ok(());
    };
    if mail.key != *key {
        return Ok(());
    }
    if !mail.content.is_object() {
        let body = serde_json::to_string(&(&mail.details, &mail.content))?;
        let digest = images::save_report(root, &body)?;
        mail.details = json!({"id":mail.details.get("id")});
        // A missing report must not make its pictures impossible to reclaim.
        mail.content =
            json!({"reportSha256":digest, "imageSha256": images::mail_images(&mail.content)});
    }
    // Older readers find receipts only under the original key. The accepted
    // bit keeps a completed delivery out of both versions' retry queues.
    *value = serde_json::to_string(&mail)?;
    Ok(())
}

pub(super) fn body(root: &Path, mail: &mut SessionMail) -> Result<(), AgentError> {
    body_limited(root, mail, u64::MAX);
    Ok(())
}

/// A sender may reserialize the same JSON objects in a different key order.
/// Only the verified report can prove that retry equivalent when the digest
/// differs. Compare compact image references, never a partial display.
pub(super) fn matches_body(
    root: &Path,
    saved: &SessionMail,
    digest: &str,
    candidate: &SessionMail,
) -> Result<bool, AgentError> {
    let bytes = serde_json::to_vec(&(&candidate.details, &candidate.content))?;
    if digest == crate::sha256_hex(&bytes) {
        return Ok(true);
    }
    // Reordering keys does not change the size of the serialized report.
    let limit = bytes.len().min(blobs::MAX_SCAN_ROW) as u64;
    drop(bytes);
    let mut original = saved.clone();
    body_limited(root, &mut original, limit);
    Ok(!original.content.is_object()
        && original.details == candidate.details
        && original.content == candidate.content)
}

pub(super) fn body_limited(root: &Path, mail: &mut SessionMail, max_bytes: u64) {
    if let Some(digest) = mail.content.get("reportSha256").and_then(Value::as_str) {
        // Leave a damaged report as a receipt. Its id, original digest, wake
        // mode and acceptance still govern retries even when the body is lost.
        if let Ok(json) = images::load_report(root, digest, max_bytes)
            && let Ok((details, content)) = serde_json::from_str::<(Value, Value)>(&json)
            // Packing an older note without an id writes a null id on the
            // receipt. Compare as in delivery_receipt, still matching real ids exactly.
            && details["id"] == mail.details["id"]
            && (content.is_string() || content.is_array())
        {
            (mail.details, mail.content) = (details, content);
        }
    }
}

pub(super) fn unpack(root: &Path, entry: &mut JournalEntry, full: bool) -> Result<(), AgentError> {
    let JournalEntry::Metadata { key, value, .. } = entry else {
        return Ok(());
    };
    if let Some(id) = key.strip_prefix(HELD) {
        *key = format!("momo-mail:{id}");
    }
    if full
        && key.starts_with("momo-mail:")
        && value.contains("reportSha256")
        && let Ok(mut mail) = serde_json::from_str::<SessionMail>(value)
        && mail.key == *key
    {
        body(root, &mut mail)?;
        *value = serde_json::to_string(&mail)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_reports_without_an_id_restore_only_to_an_unidentified_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let note = SessionMail {
            key: "momo-mail:1".into(),
            details: json!({"kind":"progress"}),
            content: json!("progress"),
            wake: false,
            folded: false,
            timestamp: 1,
            accepted: true,
        };
        let mut entry = note.entry().unwrap();
        pack(dir.path(), &mut entry).unwrap();
        let JournalEntry::Metadata { value, .. } = entry else {
            panic!("mail must be stored as metadata");
        };
        let mut receipt: SessionMail = serde_json::from_str(&value).unwrap();
        assert!(receipt.content.is_object());
        let mut foreign = receipt.clone();
        foreign.details["id"] = json!("another-report");
        body(dir.path(), &mut foreign).unwrap();
        assert_eq!(foreign.content, receipt.content);
        body(dir.path(), &mut receipt).unwrap();
        assert_eq!(receipt, note);
    }
}
