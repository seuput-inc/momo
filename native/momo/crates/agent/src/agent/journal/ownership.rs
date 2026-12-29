//! Import only transcript entries. The coordinator supplies a new local header
//! and never transfers live turn checkpoints or adapter configuration.
use super::*;

pub const LOGICAL_CHAT: &str = "logicalChatId";
pub const MOVE: &str = "botMove";
pub const OWNER: &str = "botMoveOwner";

impl JournalStore {
    pub fn portable_history(&self, id: &str) -> Result<JournalSnapshot, AgentError> {
        journal_io(|| {
            let (file, stamp) = self.catalog_boundary(id)?;
            let (read, repair) = read_journal(
                self.root(),
                id,
                file.take(stamp.len),
                Replay::Portable,
                Indexed::empty(id),
            )?;
            let saved = read.snapshot;
            if repair.is_some()
                || read.end != stamp.len
                || saved.open_turn.is_some()
                || saved.metadata.keys().any(|k| k.starts_with("momo-mail:"))
                || saved.mail.values().any(|m| m.content.is_object())
            {
                return Err(untrusted_journal(self.root(), "incomplete conversation"));
            }
            Ok(saved)
        })
    }

    /// Keep the staged file self-contained, including images. No shared
    /// blobs or receipts can be left behind by a cancelled reservation.
    pub fn stage_conversation(
        &self,
        mut header: JournalHeader,
        messages: &[(u64, ConversationMessage)],
        reports: &[(usize, SessionMail)],
    ) -> Result<(), AgentError> {
        let path = self.path_for(&header.journal_id)?;
        if matches!(header.backend, BackendId::ProviderCli(_)) && !messages.is_empty() {
            for key in [PROVIDER_FROM_KEY, PROVIDER_MEDIA_FROM_KEY] {
                header
                    .metadata
                    .insert(key.into(), messages.len().to_string());
            }
            header
                .metadata
                .insert(PROVIDER_HANDOFF_KEY.into(), "1".into());
        }
        let mut bytes = Vec::new();
        encode_jsonl_line(&mut bytes, &JournalEntry::Header(header))?;
        if bytes.len() as u64 >= MAX_HEADER_LINE_BYTES {
            return Err(untrusted_journal(&path, "header too long"));
        }
        let mut reports = reports.iter().peekable();
        for i in 0..=messages.len() {
            while let Some((_, mail)) = reports.next_if(|(at, _)| *at == i) {
                encode_jsonl_line(&mut bytes, &mail.entry()?)?;
            }
            if let Some((timestamp_ms, message)) = messages.get(i) {
                encode_jsonl_line(
                    &mut bytes,
                    &JournalEntry::Message {
                        seq: i as u64 + 1,
                        timestamp_ms: *timestamp_ms,
                        message: message.clone(),
                    },
                )?;
            }
        }
        if reports.next().is_some() {
            return Err(untrusted_journal(&path, "invalid message order"));
        }
        let mut files = JournalFiles::enter(&path)?;
        files.close(&path)?;
        if self.trusted_root()? && regular_journal(&path)?.is_some() && fs::read(&path)? != bytes {
            return Err(untrusted_journal(&path, "conversation already exists"));
        }
        // Also repeat the directory sync on a retry after an ambiguous rename.
        crate::disk::tree::write_durable_bytes(&path, &bytes, Some(0o600), 0o700).map_err(|err| {
            AgentError::Transport {
                message: err.message,
            }
        })
    }
}

/// Keep the report's position when a CLI names its pending conversation.
/// Writing all reports at the end loses ordering on restart, especially for
/// reports with equal timestamps.
pub(super) fn interleave(
    entries: &mut Vec<JournalEntry>,
    saved: JournalMail,
) -> Result<(), AgentError> {
    if saved.mail.is_empty() {
        return Ok(());
    }
    let mut mail = saved
        .mail
        .into_values()
        .map(|m| {
            (
                saved
                    .mail_positions
                    .get(&m.key)
                    .copied()
                    .unwrap_or(entries.len()),
                m,
            )
        })
        .collect::<Vec<_>>();
    mail.sort_by_key(|(at, m)| (*at, m.timestamp));
    let mut rows = std::mem::take(entries).into_iter();
    let mut previous = 0;
    for (at, mail) in mail {
        entries.extend(rows.by_ref().take(at - previous));
        previous = at;
        entries.push(mail.entry()?);
    }
    entries.extend(rows);
    Ok(())
}
