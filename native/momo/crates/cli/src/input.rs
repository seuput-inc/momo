//! Message text from a file or stdin, read the same way on macOS and on Windows: a byte-order mark is dropped, a
//! UTF-16 file (what Windows PowerShell 5's `>` and `Out-File` write) is decoded, CRLF line ends read as LF, and one
//! final line end is dropped, as a shell's `$(cat file)` would.

use std::path::Path;

fn utf16(bytes: &[u8], big_endian: bool) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|pair| {
        if big_endian {
            u16::from_be_bytes([pair[0], pair[1]])
        } else {
            u16::from_le_bytes([pair[0], pair[1]])
        }
    });
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .ok()
}

/// The text of `bytes`. `strict` refuses what is not UTF-8 (or UTF-16 with its mark); otherwise bad bytes read as
/// U+FFFD, as stdin always did.
pub fn decode(bytes: &[u8], strict: bool) -> Result<String, String> {
    let text = if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        decode_utf8(rest, strict)?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        utf16(rest, false).ok_or("is not valid UTF-16 text")?
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        utf16(rest, true).ok_or("is not valid UTF-16 text")?
    } else {
        decode_utf8(bytes, strict)?
    };
    let mut text = text.replace("\r\n", "\n");
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

fn decode_utf8(bytes: &[u8], strict: bool) -> Result<String, String> {
    if strict {
        String::from_utf8(bytes.to_vec()).map_err(|_| {
            "is not UTF-8 text (save it as UTF-8, or UTF-16 with its byte-order mark)".to_owned()
        })
    } else {
        Ok(String::from_utf8_lossy(bytes).into_owned())
    }
}

/// The text of the file at `path`, a relative one read from `cwd`.
pub fn read_file(path: &str, cwd: &str) -> Result<String, String> {
    let given = Path::new(path);
    let file = if given.is_absolute() || cwd.is_empty() {
        given.to_path_buf()
    } else {
        Path::new(cwd).join(given)
    };
    let bytes = std::fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
    decode(&bytes, true).map_err(|why| format!("{} {why}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "첫 줄 \"quoted\" 'single' $dollar `tick`\n둘째 줄\twith tab\n\n  indented";

    #[test]
    fn reads_the_same_text_whatever_wrote_it() {
        let lf = format!("{TEXT}\n");
        let crlf = lf.replace('\n', "\r\n");
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(crlf.as_bytes());
        let mut le = vec![0xFF, 0xFE];
        le.extend(crlf.encode_utf16().flat_map(u16::to_le_bytes));
        let mut be = vec![0xFE, 0xFF];
        be.extend(lf.encode_utf16().flat_map(u16::to_be_bytes));
        for bytes in [lf.as_bytes(), crlf.as_bytes(), &bom, &le, &be] {
            assert_eq!(decode(bytes, true).unwrap(), TEXT);
        }
        // Only one final line end goes; the blank line inside stays.
        assert_eq!(decode(b"a\n\n", true).unwrap(), "a\n");
    }

    #[test]
    fn a_file_that_is_not_text_is_refused_and_stdin_reads_on() {
        assert!(
            decode(&[0x61, 0xFF, 0x62], true)
                .unwrap_err()
                .contains("not UTF-8")
        );
        assert_eq!(decode(&[0x61, 0xFF, 0x62], false).unwrap(), "a\u{fffd}b");
        assert!(decode(&[0xFF, 0xFE, 0x61], true).is_err());
    }

    #[test]
    fn reads_a_file_named_with_spaces_relative_to_the_folder() {
        let dir = std::env::temp_dir().join(format!("momo-input {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("my brief.md"), format!("{TEXT}\r\n")).unwrap();
        let cwd = dir.display().to_string();
        assert_eq!(read_file("my brief.md", &cwd).unwrap(), TEXT);
        let absolute = dir.join("my brief.md").display().to_string();
        assert_eq!(read_file(&absolute, "").unwrap(), TEXT);
        let missing = read_file("nope.md", &cwd).unwrap_err();
        assert!(missing.starts_with("cannot read "), "{missing}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
