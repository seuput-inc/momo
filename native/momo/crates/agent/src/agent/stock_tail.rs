//! The end of a stock session file as messages (`sidecar` in `momo-agentctl` reads the same for its lanes).

use serde_json::{Value, json};

/// The custom message type stock journals a report under (`agent-control-contracts.ts`; `agentctl::rules::mail`).
pub const MAIL_CUSTOM_TYPE: &str = "momo.mail";

/// The messages at the end of a stock session file (`{"type":"message","message":{role, content}}` lines, and a mail
/// as its live `custom` message), for `agent.persistedHistory` and the handoff authority's check of a lost answer
/// (R14). Reads at most the last 1 MiB. A cut into the file starts at the
/// first whole line after it (the byte before the cut decides whether the cut is already a line start), so a cut inside
/// a line or a multi-byte character costs only that line, never the rest (R16 B2b).
pub fn stock_session_tail(file: &str) -> Vec<Value> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(file) else {
        return Vec::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let start = len.saturating_sub(1 << 20);
    if f.seek(SeekFrom::Start(start.saturating_sub(1))).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if f.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let whole = if start == 0 {
        &bytes[..]
    } else {
        bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(&[][..], |at| &bytes[at + 1..])
    };
    whole
        .split(|&b| b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter_map(|mut entry| match entry["type"].as_str() {
            Some("message") => Some(entry["message"].take()),
            // R16 B2a × B5: Another session's mail is journaled as a top-level `custom_message` row; it reads as the
            // live `custom` message it was, which main makes the user turn it is (the question and any handoff in it).
            Some("custom_message") if entry["customType"] == MAIL_CUSTOM_TYPE => Some(json!({
                "role": "custom",
                "customType": MAIL_CUSTOM_TYPE,
                "content": entry["content"].take(),
            })),
            _ => None,
        })
        .collect()
}
