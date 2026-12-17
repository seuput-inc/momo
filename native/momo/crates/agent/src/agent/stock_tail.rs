//! The end of a stock session file as messages (`sidecar` in `momo-agentctl` reads the same for its lanes).

use serde_json::{Value, json};

/// The custom message type stock journals a report under (`agent-control-contracts.ts`; `agentctl::rules::mail`).
pub const MAIL_CUSTOM_TYPE: &str = "momo.mail";

/// The report ids a stock session file journaled (its `momo.mail` `custom_message` entries' `details.id`), read from
/// the whole file: the tail `stock_session_tail` reads keeps no report id, and may begin after the entry. A line that
/// is not JSON is skipped as the tail skips it; a file that cannot be read is an error, never an empty answer.
pub fn stock_session_mail(file: &str) -> std::io::Result<Vec<String>> {
    use std::io::BufRead;
    let mut reader = std::io::BufReader::new(std::fs::File::open(file)?);
    let (mut ids, mut line) = (Vec::new(), Vec::new());
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(ids);
        }
        // Most lines are no report: only one that names the type is parsed.
        if !line
            .windows(MAIL_CUSTOM_TYPE.len())
            .any(|part| part == MAIL_CUSTOM_TYPE.as_bytes())
        {
            continue;
        }
        let Ok(entry) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if entry["type"] == "custom_message"
            && entry["customType"] == MAIL_CUSTOM_TYPE
            && let Some(id) = entry["details"]["id"].as_str().filter(|id| !id.is_empty())
        {
            ids.push(id.to_owned());
        }
    }
}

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
