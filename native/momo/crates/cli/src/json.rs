//! Reading JSON the way JavaScript's `JSON.parse` over a UTF-8 decoded stream does, where serde_json is stricter:
//! bytes that are not UTF-8 and `\uXXXX` escapes of half a surrogate pair become U+FFFD instead of an error.
//! Momo cuts titles by UTF-16 unit, so a title cut through an emoji arrives as a lone `\ud83d`; refusing that
//! line would leave its request without an answer for good.

use serde_json::Value;

#[path = "../../base/src/surrogates.rs"]
mod surrogates;
use surrogates::whole_surrogates;

pub fn parse(bytes: &[u8]) -> Option<Value> {
    read(bytes).ok()
}

/// Why a text was not read: serde_json stops at 128 levels of nesting, which `JSON.parse` reads.
#[derive(Debug, PartialEq, Eq)]
pub enum Unread {
    NotJson,
    TooDeep,
}

pub fn read(bytes: &[u8]) -> Result<Value, Unread> {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(&whole_surrogates(&text)).map_err(|error| {
        if error.to_string().starts_with("recursion limit exceeded") {
            Unread::TooDeep
        } else {
            Unread::NotJson
        }
    })
}

/// The length of `bytes` in UTF-16 units, as JavaScript counts a decoded string.
pub fn utf16_units(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .map(|b| match b {
            0x80..=0xBF => 0,
            0xF0..=0xFF => 2,
            _ => 1,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn half_surrogates_read_as_the_replacement_character() {
        for (text, expected) in [
            (r#"{"t":"a\ud83d"}"#, json!({"t": "a\u{fffd}"})),
            (r#"{"t":"\ude00b"}"#, json!({"t": "\u{fffd}b"})),
            (r#"{"t":"\ud83d\ud83d\ude00"}"#, json!({"t": "\u{fffd}😀"})),
            (
                r#"{"t":"\ud83dx\ude00"}"#,
                json!({"t": "\u{fffd}x\u{fffd}"}),
            ),
            (r#"{"t":"\ud83d\ude00"}"#, json!({"t": "😀"})),
            (r#"{"t":"\\ud83d"}"#, json!({"t": "\\ud83d"})),
            (r#"{"t":"\\\ud83d"}"#, json!({"t": "\\\u{fffd}"})),
            (r#"{"t":"가\n\u00e9"}"#, json!({"t": "가\né"})),
        ] {
            assert_eq!(parse(text.as_bytes()), Some(expected), "{text}");
        }
    }

    #[test]
    fn bytes_that_are_not_utf8_read_as_the_replacement_character() {
        assert_eq!(
            parse(b"{\"t\":\"a\xffb\"}"),
            Some(json!({"t": "a\u{fffd}b"}))
        );
        assert_eq!(parse(b"{\"t\":"), None);
        assert_eq!(parse(br#"{"t":"\ud8"}"#), None);
    }

    #[test]
    fn counts_utf16_units() {
        assert_eq!(utf16_units("abc".as_bytes()), 3);
        assert_eq!(utf16_units("가나".as_bytes()), 2);
        assert_eq!(utf16_units("é😀".as_bytes()), 3);
    }
}
