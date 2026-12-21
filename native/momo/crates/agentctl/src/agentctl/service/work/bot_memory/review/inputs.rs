//! Stock messages stay behind the host's visibility checks. The native
//! append-only journal has a seekable cursor at the last finished turn.
use super::*;
use crate::agent::journal::{JournalStore, TurnCheckpoint, TurnCheckpointOutcome};
use crate::agentctl::service::{text::content_text, types::AgentMessage};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

pub(super) fn session(row: &StoredSession) -> &str {
    row.native_handle
        .as_ref()
        .map_or(&row.path, |h| &h.native_id)
}

pub(super) fn file(profile: &Path, row: &StoredSession) -> R<PathBuf> {
    if let Some(handle) = &row.native_handle {
        let id = handle
            .journal_id()
            .ok_or_else(|| unavailable("Missing journal id"))?;
        JournalStore::new(profile.join("agent-journals"))
            .path_for(&id)
            .map_err(unavailable)
    } else if crate::agentctl::runtime::saved_stock_identity(&row.path, &row.id, &row.cwd) {
        Ok(PathBuf::from(&row.path))
    } else {
        fail("Unverified bot chat")
    }
}

fn boundary(file: &mut fs::File, end: u64) -> io::Result<String> {
    let mut data = vec![0; end.min(4096) as usize];
    file.seek(SeekFrom::Start(end - data.len() as u64))?;
    file.read_exact(&mut data)?;
    Ok(sha256_hex(&data))
}

impl Position {
    pub(super) fn native(
        &mut self,
        profile: &Path,
        row: &StoredSession,
        out: &mut Vec<Candidate>,
    ) -> R<()> {
        let handle = row
            .native_handle
            .as_ref()
            .ok_or_else(|| unavailable("Missing handle"))?;
        let id = handle
            .journal_id()
            .ok_or_else(|| unavailable("Missing journal id"))?;
        let (header, mut file) = JournalStore::new(profile.join("agent-journals"))
            .catalog_file(&id)
            .map_err(unavailable)?;
        if !crate::sessions::bot_chat_header_matches(
            &header,
            handle.backend,
            &handle.native_id,
            &row.cwd,
        ) {
            return fail("Bot journal changed project");
        }
        if self.end != 0 && boundary(&mut file, self.end).ok().as_ref() != Some(&self.boundary) {
            // Never count a rewritten prefix as independent confirmation.
            return fail("Journal prefix changed");
        }
        let mut reader = BufReader::new(file);
        let mut at = self.end;
        let mut line = Vec::new();
        let mut owner = None;
        loop {
            line.clear();
            let size = reader
                .by_ref()
                .take(16 * 1024 * 1024)
                .read_until(b'\n', &mut line)
                .map_err(unavailable)?;
            if !line.ends_with(b"\n") {
                break;
            }
            at += size as u64;
            let row: Value = serde_json::from_slice(&line).map_err(unavailable)?;
            if row["type"] == "message" && row["message"]["role"] == "user" {
                let message = &row["message"];
                owner = message["content"]
                    .as_str()
                    .filter(|s| {
                        s.len() <= 512
                            && message["synthetic"] != true
                            && message["attribution"].is_null()
                    })
                    .map(str::to_owned);
            }
            if row["type"] == "checkpoint"
                && let Ok(TurnCheckpoint::Finished { outcome, recovered }) =
                    serde_json::from_value(row["turn"].clone())
            {
                if let Some(words) = owner.take()
                    && !recovered
                    && outcome == TurnCheckpointOutcome::Completed
                    && let Some(ms) = row["timestamp_ms"].as_u64()
                {
                    self.observe(&words, ms, false, out);
                }
                self.end = at;
            }
        }
        self.boundary = boundary(reader.get_mut(), self.end).map_err(unavailable)?;
        Ok(())
    }

    pub(super) fn stock(&mut self, messages: &[AgentMessage], out: &mut Vec<Candidate>) -> R<()> {
        let marker = |msg: &AgentMessage| {
            fingerprint(&format!(
                "{:?}{}",
                msg.timestamp,
                content_text(msg.content.as_ref())
            ))
        };
        let start = self.end as usize;
        if start > 0 && messages.get(start - 1).map(marker).as_ref() != Some(&self.boundary) {
            return fail("Chat branch changed");
        }
        let mut owner = None;
        for (i, msg) in messages.iter().enumerate().skip(start) {
            if msg.role == "user" {
                owner = (msg.synthetic != Some(true) && msg.attribution.is_none()).then_some(msg);
            } else if msg.role == "assistant"
                && matches!(
                    msg.stop_reason.as_deref(),
                    Some("stop" | "error" | "aborted")
                )
            {
                if let Some(user) = owner.take()
                    && msg.stop_reason.as_deref() == Some("stop")
                    && let Some(at) = user.timestamp.as_ref().and_then(Value::as_u64)
                {
                    self.observe(&content_text(user.content.as_ref()), at, false, out);
                }
                self.end = i as u64 + 1;
                self.boundary = marker(msg);
            }
        }
        Ok(())
    }
}
