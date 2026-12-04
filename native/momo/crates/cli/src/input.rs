//! Message text from a file or stdin, read the same way on macOS and on Windows: a byte-order mark is dropped, a
//! UTF-16 file (what Windows PowerShell 5's `>` and `Out-File` write) is decoded, CRLF line ends read as LF, and one
//! final line end is dropped, as a shell's `$(cat file)` would.
//!
//! Every read stops past `MAX_INPUT_BYTES`, well inside a request line's cap (`protocol::MAX_FRAME_BYTES`), so an
//! oversized file or an endless pipe is refused here instead of reaching Momo, and a read error is said, never sent
//! as an empty message.

use std::io::Read;
use std::path::Path;

/// The most a message file or stdin may hold: 1 MiB, a quarter of a request line even before JSON escaping.
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;

/// Why an input could not be used: `reason` is the `--json` refusal's (`input_too_large`, `unreadable_input`,
/// `not_text`).
#[derive(Debug, PartialEq)]
pub struct Bad {
    pub reason: &'static str,
    pub message: String,
}

/// At most `MAX_INPUT_BYTES` of `reader` (`what` names it in the refusal).
pub fn read_bounded(reader: &mut dyn Read, what: &str) -> Result<Vec<u8>, Bad> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Bad {
            reason: "unreadable_input",
            message: format!("cannot read {what}: {e}"),
        })?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Bad {
            reason: "input_too_large",
            message: format!(
                "{what} holds more than {MAX_INPUT_BYTES} bytes (1 MiB); put the long part in a file the session reads instead"
            ),
        });
    }
    Ok(bytes)
}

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
pub fn read_file(path: &str, cwd: &str) -> Result<String, Bad> {
    let given = Path::new(path);
    let file = if given.is_absolute() || cwd.is_empty() {
        given.to_path_buf()
    } else {
        Path::new(cwd).join(given)
    };
    let shown = file.display().to_string();
    let mut opened = std::fs::File::open(&file).map_err(|e| Bad {
        reason: "unreadable_input",
        message: format!("cannot read {shown}: {e}"),
    })?;
    let bytes = read_bounded(&mut opened, &shown)?;
    decode(&bytes, true).map_err(|why| Bad {
        reason: "not_text",
        message: format!("{shown} {why}"),
    })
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
        assert_eq!(missing.reason, "unreadable_input");
        assert!(missing.message.starts_with("cannot read "), "{missing:?}");
        // One byte over the cap is refused; the cap itself reads.
        std::fs::write(dir.join("big.md"), vec![b'a'; MAX_INPUT_BYTES + 1]).unwrap();
        assert_eq!(
            read_file("big.md", &cwd).unwrap_err().reason,
            "input_too_large"
        );
        std::fs::write(dir.join("cap.md"), vec![b'a'; MAX_INPUT_BYTES]).unwrap();
        assert_eq!(read_file("cap.md", &cwd).unwrap().len(), MAX_INPUT_BYTES);
        // A UTF-16 file cut in the middle of a character is refused, never read as nothing.
        std::fs::write(dir.join("cut.md"), [0xFF, 0xFE, 0x61, 0x00, 0x62]).unwrap();
        assert_eq!(read_file("cut.md", &cwd).unwrap_err().reason, "not_text");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_endless_stdin_stops_at_the_cap() {
        let mut endless = std::io::repeat(b'x');
        let refused = read_bounded(&mut endless, "stdin").unwrap_err();
        assert_eq!(refused.reason, "input_too_large");
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("pipe broke"))
            }
        }
        let broken = read_bounded(&mut Broken, "stdin").unwrap_err();
        assert_eq!(broken.reason, "unreadable_input");
        assert!(broken.message.contains("pipe broke"));
    }
}
