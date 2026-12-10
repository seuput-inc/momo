//! What main's Windows lid backend reads from `powercfg` (was `lid-backend-windows.ts`'s `parseActiveScheme` and
//! `parseAcValue`). Main still runs powercfg itself: the quit path restores synchronously (§1.3a,c), so it compares
//! `idle` (the query as it reads while held) instead of parsing.
//!
//! Methods: `keepAwake.lidScheme {output}` → the active scheme's GUID, lowercase, from `powercfg /getactivescheme`;
//! `keepAwake.lidAction {output}` → `{ac, idle}` from `powercfg /query <scheme> SUB_BUTTONS LIDACTION`.

use serde::{Deserialize, Serialize};

use crate::server::{Call, Fault, Reply};

#[derive(Deserialize)]
struct Output {
    output: String,
}

/// The lid close action a query reports.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct LidAction {
    /// The AC value (0 is "do nothing").
    pub ac: u64,
    /// The same output with the AC value read as 0: what the query prints while the hold is in place.
    pub idle: String,
}

const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

fn guid_at(bytes: &[u8]) -> bool {
    let mut at = 0;
    for (index, len) in GROUPS.into_iter().enumerate() {
        if index > 0 {
            if bytes.get(at) != Some(&b'-') {
                return false;
            }
            at += 1;
        }
        match bytes.get(at..at + len) {
            Some(group) if group.iter().all(u8::is_ascii_hexdigit) => at += len,
            _ => return false,
        }
    }
    true
}

/// The first GUID in `/getactivescheme`'s output, lowercase.
pub fn active_scheme(output: &str) -> Result<String, Fault> {
    let bytes = output.as_bytes();
    (0..bytes.len())
        .find(|&at| guid_at(&bytes[at..]))
        .map(|at| output[at..at + 36].to_ascii_lowercase())
        .ok_or_else(|| {
            let head: String = output.chars().take(200).collect();
            Fault::new(
                "powercfg_output",
                format!(
                    "powercfg /getactivescheme: no scheme GUID in {}",
                    serde_json::Value::String(head)
                ),
            )
        })
}

/// A line ending in `: 0x<hex>` (whitespace allowed around): the byte range of its hex digits in the line.
fn index_value(line: &str) -> Option<std::ops::Range<usize>> {
    let trimmed = line.trim_end();
    let digits = trimmed.trim_end_matches(|c: char| c.is_ascii_hexdigit());
    let start = digits.len();
    if start == trimmed.len() {
        return None;
    }
    let before = digits
        .strip_suffix("0x")
        .or_else(|| digits.strip_suffix("0X"))?;
    before
        .trim_end()
        .ends_with(':')
        .then_some(start..trimmed.len())
}

/// The two index values a `/query` of one setting prints, AC first, then DC. The labels are localized ("Current AC
/// Power Setting Index", "현재 AC 전원 설정 인덱스"), so only the `: 0x…` values are read.
pub fn lid_action(output: &str) -> Result<LidAction, Fault> {
    let mut values = Vec::new();
    let mut start = 0;
    for line in output.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        if let Some(range) = index_value(line) {
            values.push(start + range.start..start + range.end);
        }
        start += line.len() + 1;
    }
    if values.len() != 2 {
        return Err(Fault::new(
            "powercfg_output",
            format!(
                "powercfg /query: expected AC and DC values, found {}",
                values.len()
            ),
        ));
    }
    let range = values.swap_remove(0);
    let ac = u64::from_str_radix(&output[range.clone()], 16)
        .map_err(|e| Fault::new("powercfg_output", format!("powercfg /query: {e}")))?;
    let mut idle = String::with_capacity(output.len());
    idle.push_str(&output[..range.start]);
    idle.extend(std::iter::repeat_n('0', range.len()));
    idle.push_str(&output[range.end..]);
    Ok(LidAction { ac, idle })
}

pub(super) async fn scheme_call(call: Call) -> Result<Reply, Fault> {
    let params: Output = call.params()?;
    Reply::json(&active_scheme(&params.output)?)
}

pub(super) async fn action_call(call: Call) -> Result<Reply, Fault> {
    let params: Output = call.params()?;
    Reply::json(&lid_action(&params.output)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

    /// `powercfg /query` for LIDACTION as Windows prints it, labels in the system's language.
    fn query(ac: u32, dc: u32, korean: bool) -> String {
        let (ac_label, dc_label) = if korean {
            ("현재 AC 전원 설정 인덱스", "현재 DC 전원 설정 인덱스")
        } else {
            (
                "Current AC Power Setting Index",
                "Current DC Power Setting Index",
            )
        };
        [
            format!("Power Scheme GUID: {BALANCED}  (Balanced)"),
            "  GUID Alias: SCHEME_BALANCED".into(),
            "    Power Setting GUID: 5ca83367-6e45-459f-a27b-476b1d01c936  (Lid close action)"
                .into(),
            "      Possible Setting Index: 000".into(),
            "      Possible Setting Friendly Name: Do nothing".into(),
            "      Possible Setting Index: 001".into(),
            format!("    {ac_label}: 0x{ac:08x}"),
            format!("    {dc_label}: 0x{dc:08x}"),
            String::new(),
        ]
        .join("\r\n")
    }

    #[test]
    fn reads_the_active_scheme_lowercase() {
        let output = format!(
            "Power Scheme GUID: {}  (Balanced)\r\n",
            BALANCED.to_uppercase()
        );
        assert_eq!(active_scheme(&output).unwrap(), BALANCED);
        let fault = active_scheme("no scheme here").unwrap_err();
        assert!(
            fault
                .message
                .contains("no scheme GUID in \"no scheme here\""),
            "{}",
            fault.message
        );
    }

    #[test]
    fn reads_the_ac_value_whatever_language_the_labels_are_in() {
        assert_eq!(lid_action(&query(1, 2, false)).unwrap().ac, 1);
        assert_eq!(lid_action(&query(3, 0, true)).unwrap().ac, 3);
        assert_eq!(
            lid_action("Current AC Power Setting Index:0X1F \n DC : 0x0")
                .unwrap()
                .ac,
            31
        );
    }

    #[test]
    fn idle_is_the_query_as_it_reads_while_held() {
        assert_eq!(
            lid_action(&query(2, 1, true)).unwrap().idle,
            query(0, 1, true)
        );
        assert_eq!(
            lid_action(&query(0, 3, false)).unwrap().idle,
            query(0, 3, false)
        );
    }

    #[test]
    fn refuses_anything_but_one_ac_and_one_dc_value() {
        for (output, found) in [
            ("nothing here", 0),
            ("AC: 0x1", 1),
            ("AC: 0x1\nDC: 0x1\nmore: 0x2", 3),
            ("AC: 1\nDC: x1", 0),
        ] {
            let fault = lid_action(output).unwrap_err();
            assert_eq!(
                fault.message,
                format!("powercfg /query: expected AC and DC values, found {found}")
            );
        }
    }
}
