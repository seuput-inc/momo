use crate::sessions::rules::*;

#[derive(serde::Deserialize)]
struct Captured {
    watched: Vec<(String, bool)>,
    legacy: Vec<(String, Option<bool>)>,
    dedupe: Vec<(Vec<String>, Vec<usize>)>,
}

fn captured() -> Captured {
    serde_json::from_str(include_str!("captured.json")).unwrap()
}

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

#[test]
fn watches_the_names_the_typescript_watched() {
    for (name, expected) in captured().watched {
        assert_eq!(watched(&name), expected, "{name:?}");
    }
}

#[test]
fn reads_the_legacy_chat_flag_as_the_typescript_did() {
    for (at, (hex, expected)) in captured().legacy.into_iter().enumerate() {
        let head = bytes(&hex);
        // `fh.read(buffer, 0, 4096, 0)`: the head is the file's first 4 096 bytes.
        let head = &head[..head.len().min(4096)];
        assert_eq!(
            legacy_chat(head),
            expected,
            "case {at}: {}",
            String::from_utf8_lossy(&head[..head.len().min(120)])
        );
    }
}

#[test]
fn keeps_the_rows_the_typescript_kept() {
    for (ids, expected) in captured().dedupe {
        let kept = first_of_each_id(ids.iter().map(String::as_str));
        assert_eq!(kept, expected, "{ids:?}");
    }
}
