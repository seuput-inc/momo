//! Node's `util.stripVTControlCharacters`, shared by the sidecar's lanes, the terminals' scrollback and the stats.

use std::borrow::Cow;

/// The CSI branch of Node's `ansi` regexp in `lib/internal/util/inspect.js`.
fn csi_end(bytes: &[u8]) -> Option<usize> {
    let mut at = 0;
    while matches!(
        bytes.get(at),
        Some(b'[' | b']' | b'(' | b')' | b'#' | b';' | b'?')
    ) {
        at += 1;
    }
    let mut last_digit = None;
    if bytes.get(at).is_some_and(u8::is_ascii_digit) {
        loop {
            for _ in 0..4 {
                if !bytes.get(at).is_some_and(u8::is_ascii_digit) {
                    break;
                }
                at += 1;
                last_digit = Some(at);
            }
            if !matches!(bytes.get(at), Some(b';' | b':')) {
                break;
            }
            at += 1;
        }
    }
    match bytes.get(at) {
        Some(
            b'0'..=b'9'
            | b'A'..=b'P'
            | b'R'..=b'T'
            | b'Z'
            | b'c'
            | b'f'..=b'n'
            | b'q'..=b'u'
            | b'y'
            | b'='
            | b'>'
            | b'<'
            | b'~',
        ) => Some(at + 1),
        // A digit can itself be the final byte when the greedy parameters have no final.
        _ => last_digit,
    }
}

fn osc_end(bytes: &[u8]) -> Option<usize> {
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            0x07 => return Some(i + 1),
            0x1b if bytes.get(i + 1) == Some(&b'\\') => return Some(i + 2),
            0xc2 if bytes.get(i + 1) == Some(&0x9c) => return Some(i + 2),
            _ => {}
        }
    }
    None
}

/// Node's `util.stripVTControlCharacters`. An unterminated OSC falls through to CSI.
pub fn strip_vt_control_characters(text: &str) -> Cow<'_, str> {
    let mut out = String::new();
    let mut kept = 0;
    let mut scan = 0;
    let mut osc_possible = true;
    while let Some(next) = text[scan..].find(['\u{1b}', '\u{9b}']) {
        let start = scan + next;
        let esc = text.as_bytes()[start] == 0x1b;
        scan = start + if esc { 1 } else { 2 };
        let bytes = &text.as_bytes()[scan..];
        let osc = if osc_possible && esc && bytes.first() == Some(&b']') {
            let end = osc_end(&bytes[1..]);
            osc_possible = end.is_some();
            end.map(|end| 1 + end)
        } else {
            None
        };
        if let Some(len) = osc.or_else(|| csi_end(bytes)) {
            out.push_str(&text[kept..start]);
            scan += len;
            kept = scan;
        }
    }
    if kept == 0 {
        return Cow::Borrowed(text);
    }
    out.push_str(&text[kept..]);
    Cow::Owned(out)
}
