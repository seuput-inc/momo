//! The active Windows power scheme and its AC lid action. Labels in powercfg's output are localized.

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

pub(super) fn is_guid(value: &str) -> bool {
    value.len() == 36 && guid_at(value.as_bytes())
}

/// The first GUID in `/getactivescheme`'s output, lowercase.
pub(super) fn active_scheme(output: &str) -> Result<String, String> {
    let bytes = output.as_bytes();
    (0..bytes.len())
        .find(|&at| guid_at(&bytes[at..]))
        .map(|at| output[at..at + 36].to_ascii_lowercase())
        .ok_or_else(|| {
            let head: String = output.chars().take(200).collect();
            format!(
                "powercfg /getactivescheme: no scheme GUID in {}",
                serde_json::Value::String(head)
            )
        })
}

/// The hex digits of a line ending in `: 0x<hex>` (whitespace allowed around).
fn index_value(line: &str) -> Option<&str> {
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
        .then_some(&trimmed[start..])
}

/// The two index values a `/query` of one setting prints, AC first, then DC. The labels are localized ("Current AC
/// Power Setting Index", "현재 AC 전원 설정 인덱스"), so only the `: 0x…` values are read.
pub(super) fn lid_action(output: &str) -> Result<u64, String> {
    let values: Vec<_> = output
        .split(['\n', '\r', '\u{2028}', '\u{2029}'])
        .filter_map(index_value)
        .collect();
    let [ac, _dc] = values.as_slice() else {
        return Err(format!(
            "powercfg /query: expected AC and DC values, found {}",
            values.len()
        ));
    };
    u64::from_str_radix(ac, 16).map_err(|e| format!("powercfg /query: {e}"))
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
            fault.contains("no scheme GUID in \"no scheme here\""),
            "{}",
            fault
        );
    }

    #[test]
    fn reads_the_ac_value_whatever_language_the_labels_are_in() {
        assert_eq!(lid_action(&query(1, 2, false)).unwrap(), 1);
        assert_eq!(lid_action(&query(3, 0, true)).unwrap(), 3);
        assert_eq!(
            lid_action("Current AC Power Setting Index:0X1F \n DC : 0x0").unwrap(),
            31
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
                fault,
                format!("powercfg /query: expected AC and DC values, found {found}")
            );
        }
    }
}
