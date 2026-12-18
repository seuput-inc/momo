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
        mail.content = json!({"reportSha256":digest});
    }
    // Never queue a report an earlier conversation already accepted. Keep its
    // receipt and reference for duplicate checks and the historical chat row.
    if mail.accepted {
        *key = format!("{HELD}{}", &key["momo-mail:".len()..]);
    }
    *value = serde_json::to_string(&mail)?;
    Ok(())
}

pub(super) fn body(root: &Path, mail: &mut SessionMail) -> Result<(), AgentError> {
    if let Some(digest) = mail.content.get("reportSha256").and_then(Value::as_str) {
        let json = images::load_report(root, digest)?;
        (mail.details, mail.content) = serde_json::from_str(&json)?;
    }
    Ok(())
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
