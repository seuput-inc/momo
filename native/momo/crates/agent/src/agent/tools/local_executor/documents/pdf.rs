//! Best-effort text from plain and Flate-compressed PDF text objects.
//! Never interpret actions, follow external references or rasterize images.
use super::MAX_BYTES;
use flate2::read::ZlibDecoder;
use std::io::Read;

fn find(input: &[u8], token: &[u8]) -> Option<usize> {
    input.windows(token.len()).position(|s| s == token)
}

pub(super) fn extract(mut data: &[u8]) -> Result<String, String> {
    let mut result = String::new();
    let mut remaining = MAX_BYTES;
    if find(data, b"/Encrypt").is_some() {
        return Err("Encrypted PDF".into());
    }
    for _ in 0..2048 {
        let Some(offset) = find(data, b"stream") else {
            break;
        };
        let dict = &data[..offset];
        data = &data[offset + 6..];
        let Some(start) = data
            .strip_prefix(b"\r\n")
            .or_else(|| data.strip_prefix(b"\n"))
        else {
            continue;
        };
        let Some(end) = find(start, b"endstream") else {
            break;
        };
        data = &start[end + 9..];
        let stream = &start[..end];
        let dict = &dict[dict.windows(6).rposition(|s| s == b"endobj").unwrap_or(0)..];
        if find(dict, b"/Image").is_some() {
            continue;
        }
        let mut buf = Vec::new();
        let content = if find(dict, b"/FlateDecode").is_some() {
            ZlibDecoder::new(stream)
                .take(remaining as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|_| "Invalid PDF compression")?;
            &buf[..]
        } else if find(dict, b"/Filter").is_none() {
            stream
        } else {
            continue;
        };
        remaining = remaining
            .checked_sub(content.len())
            .ok_or("PDF expansion limit exceeded")?;
        text_objects(content, &mut result)?;
    }
    if result.trim().is_empty() {
        Err("No supported PDF text (scans and custom fonts may require OCR)".into())
    } else {
        Ok(result)
    }
}

fn text_objects(mut bytes: &[u8], out: &mut String) -> Result<(), String> {
    let mut active = false;
    let mut array = false;
    let mut pending = String::new();
    while let Some(&b) = bytes.first() {
        match b {
            b'%' => bytes = bytes.splitn(2, |c| *c == b'\n').nth(1).unwrap_or_default(),
            b'<' if bytes.starts_with(b"<<") => bytes = &bytes[2..],
            b'(' | b'<' => {
                let Some(value) = literal(&mut bytes) else {
                    break;
                };
                if active {
                    pending.push_str(&value);
                }
            }
            b'[' => {
                array = true;
                bytes = &bytes[1..];
            }
            b']' => {
                array = false;
                bytes = &bytes[1..];
            }
            _ if b.is_ascii_whitespace() => bytes = &bytes[1..],
            _ => {
                let n = bytes
                    .iter()
                    .position(|c| c.is_ascii_whitespace() || b"[]()<>%".contains(c))
                    .unwrap_or(bytes.len())
                    .max(1);
                let op = &bytes[..n];
                bytes = &bytes[n..];
                match op {
                    b"BT" => active = true,
                    b"ET" => active = false,
                    b"Tj" | b"TJ" | b"'" | b"\"" if active && !array && !pending.is_empty() => {
                        if pending.len() >= MAX_BYTES.saturating_sub(out.len()) {
                            return Err("PDF output limit exceeded".into());
                        }
                        out.push_str(&pending);
                        out.push('\n');
                    }
                    _ => {}
                }
                if !array {
                    pending.clear();
                }
            }
        }
    }
    Ok(())
}

fn literal(input: &mut &[u8]) -> Option<String> {
    let mut data = Vec::new();
    let hex = input[0] == b'<';
    let mut bytes = input[1..].iter().copied().peekable();
    let mut depth = 1usize;
    let mut high = None;
    loop {
        let c = bytes.next()?;
        if hex {
            if c == b'>' {
                if let Some(h) = high {
                    data.push(h << 4);
                }
                break;
            }
            if c.is_ascii_whitespace() {
                continue;
            }
            let digit = (c as char).to_digit(16)? as u8;
            if let Some(h) = high.take() {
                data.push((h << 4) | digit);
            } else {
                high = Some(digit);
            }
            continue;
        }
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            b'\\' => {
                let escaped = bytes.next()?;
                let decoded = match escaped {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'b' => 8,
                    b'f' => 12,
                    b'\r' => {
                        bytes.next_if_eq(&b'\n');
                        continue;
                    }
                    b'\n' => continue,
                    b'0'..=b'7' => {
                        let mut value = escaped - b'0';
                        for _ in 0..2 {
                            if let Some(d) = bytes.next_if(|d| matches!(d, b'0'..=b'7')) {
                                value = (value << 3) | (d - b'0');
                            }
                        }
                        value
                    }
                    _ => escaped,
                };
                data.push(decoded);
                continue;
            }
            _ => {}
        }
        data.push(c);
    }
    *input = &input[input.len() - bytes.len()..];
    if let Some(utf16) = data.strip_prefix(&[0xfe, 0xff]) {
        Some(
            char::decode_utf16(
                utf16
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(u16::from_be_bytes),
            )
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect(),
        )
    } else {
        Some(String::from_utf8_lossy(&data).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_arrays_cannot_replay_pending_text() {
        let mut out = String::new();
        text_objects(b"BT [(one) Tj Tj] TJ ET", &mut out).unwrap();
        assert_eq!(out, "one\n");
        out = "x".repeat(MAX_BYTES - 1);
        assert!(text_objects(b"BT (a) Tj ET", &mut out).is_err());
        assert_eq!(out.len(), MAX_BYTES - 1);
    }
}
