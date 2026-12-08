use crate::control::js::*;
use crate::control::tests::captured;

#[test]
fn spells_numbers_as_javascript_did() {
    let rows = captured("numbers");
    assert_eq!(rows.len(), 37);
    for row in rows {
        let text = row[0].as_str().unwrap();
        let value: f64 = text.parse().unwrap();
        assert_eq!(number(value), row[1].as_str().unwrap(), "{text}");
    }
}

#[test]
fn reads_absolute_paths_as_node_did() {
    let rows = captured("absolute");
    assert_eq!(rows.len(), 22);
    for row in rows {
        let path = row[0].as_str().unwrap();
        assert_eq!(is_absolute_win32(path), row[1].as_bool().unwrap(), "{path}");
        assert_eq!(is_absolute_posix(path), row[2].as_bool().unwrap(), "{path}");
    }
}

#[test]
fn a_blank_line_is_what_trim_empties() {
    assert!(is_blank(""));
    assert!(is_blank(" \t\r\u{a0}\u{feff}\u{2028}\u{3000}"));
    assert!(!is_blank("\u{85}"));
    assert!(!is_blank(" x "));
    assert_eq!(trim("\u{feff} a b\r\n"), "a b");
}

#[test]
fn spells_any_value_as_string_did() {
    for (raw, expected) in [
        (None, "undefined"),
        (Some("2"), "2"),
        (Some("\"1\""), "1"),
        (Some("null"), "null"),
        (Some("1.5"), "1.5"),
        (
            Some("[1,[2,null],\"a\",{\"b\":1},true]"),
            "1,2,,a,[object Object],true",
        ),
        (Some("{\"a\":1}"), "[object Object]"),
        (Some("true"), "true"),
        (Some("1e21"), "1e+21"),
        (Some("1e-7"), "1e-7"),
        (Some("1e400"), "Infinity"),
    ] {
        assert_eq!(string_of(raw), expected, "{raw:?}");
    }
}
