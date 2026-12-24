use std::path::PathBuf;

use serde_json::value::RawValue;

use super::*;

#[derive(Deserialize)]
struct Case {
    name: String,
    here: bool,
    lines: Vec<Value>,
    end: String,
    /// Raw: one of the answers holds half a character.
    stock: Box<RawValue>,
    folder: Option<String>,
}

struct Sessions {
    _dir: tempfile::TempDir,
    root: PathBuf,
    file: PathBuf,
}

fn sessions(text: &str) -> Sessions {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("sessions");
    let file = root.join("project").join("chat.jsonl");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    Sessions {
        _dir: dir,
        root,
        file,
    }
}

const HEAD_LINE: &str = "{\"type\":\"session\",\"version\":3,\"id\":\"s\",\"cwd\":\"/work\"}\n";

fn message(id: usize, parent: Option<usize>, message: &Value) -> String {
    let entry = json!({"type":"message","id":format!("e{id}"),"parentId":parent.map(|id| format!("e{id}")),
        "timestamp":"2026-01-02T03:04:05.678Z","message":message});
    format!("{entry}\n")
}

fn said(text: &str) -> Value {
    json!({"role":"user","content":[{"type":"text","text":text}]})
}

/// `cases.json` is stock's own answers; `scripts/tooling/stored-tail-stock.test.ts` asks the installed omp again.
#[test]
fn every_journal_reads_as_stock_reads_it_or_is_left_to_stock() {
    let cases: Vec<Case> = serde_json::from_str(include_str!("cases.json")).unwrap();
    for case in cases {
        let lines: Vec<String> = case
            .lines
            .iter()
            .map(|line| match line {
                Value::String(line) => line.clone(),
                line => line.to_string(),
            })
            .collect();
        let at = sessions(&(lines.join("\n") + &case.end));
        let read = tail(&at.root, &at.file);
        if case.here {
            let stock: Vec<Value> = serde_json::from_str(case.stock.get()).unwrap();
            assert_eq!(
                read,
                Some(super::super::tail::newest(stock)),
                "{}",
                case.name
            );
        } else {
            assert_eq!(read, None, "{}", case.name);
        }
        let folder =
            header(&at.root, &at.file).map(|header| format!("{} {}", header.id, header.cwd));
        assert_eq!(folder, case.folder, "{}", case.name);
    }
}

/// Only the end is read, wherever the pieces it is read in are cut: a broken line far above stays unseen.
#[test]
fn a_long_session_is_read_from_its_end_across_every_cut() {
    for shift in 0..4 {
        let long = "한글".repeat(700);
        let mut text = format!("{HEAD_LINE}{{\"broken\n");
        for id in 0..2000 {
            let more = if id == 1999 { shift } else { 0 };
            text += &message(
                id,
                id.checked_sub(1),
                &said(&format!("{id} {long}{}", "x".repeat(more))),
            );
        }
        let at = sessions(&text);
        let rows = tail(&at.root, &at.file).unwrap();
        assert!(rows.len() > 40, "{}", rows.len());
        for (row, id) in rows.iter().rev().zip((0..2000).rev()) {
            let shown = row["content"][0]["text"].as_str().unwrap();
            assert!(shown.starts_with(&format!("{id} 한글")));
        }
    }
}

#[test]
fn a_row_longer_than_every_read_shows_its_end() {
    let long = format!("{}the end", "x".repeat(20 << 20));
    let text = [
        HEAD_LINE.to_owned(),
        message(0, None, &said("above")),
        message(1, Some(0), &said(&long)),
    ];
    let at = sessions(&text.concat());
    let rows = tail(&at.root, &at.file).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows[1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .ends_with("the end")
    );
}

fn asked(id: usize, parent: usize, call: &str) -> String {
    message(
        id,
        Some(parent),
        &json!({"role":"assistant","content":[{"type":"toolCall","id":call,"name":"bash","arguments":{}}]}),
    )
}

/// A call id can be used again, and stock pairs the call with the result above it. Where the rows end below the start,
/// nobody looked for one.
#[test]
fn a_call_without_a_result_is_stocks_unless_the_whole_branch_was_read() {
    let session = |rows: usize| {
        let mut text = format!("{HEAD_LINE}{}", message(0, None, &said("go")));
        for id in 1..=rows {
            text += &message(id, Some(id - 1), &said("more"));
        }
        text + &asked(rows + 1, rows, "x")
    };
    let short = sessions(&session(5));
    let rows = tail(&short.root, &short.file).unwrap();
    assert_eq!(rows[6]["strippedToolCalls"], 1);
    let long = sessions(&session(500));
    assert!(tail(&long.root, &long.file).is_none());
}

/// What is held in memory at a time has an end: past it the journal is stock's.
#[test]
fn a_line_or_a_kept_part_past_its_bound_is_left_to_stock() {
    // A row of 33 MiB is read whole before the reader has held 32 MiB of it without finding where it starts.
    for past in [1 << 20, 9 << 20] {
        let line = message(0, None, &said(&"x".repeat(LONGEST_LINE + past)));
        let at = sessions(&format!("{HEAD_LINE}{line}"));
        assert!(tail(&at.root, &at.file).is_none(), "{past}");
    }
    // The same with nothing before it: its last read ends at the start of the file.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("row.jsonl");
    for (size, read) in [(LONGEST_LINE, true), (LONGEST_LINE + (1 << 20), false)] {
        std::fs::write(&file, vec![b'x'; size]).unwrap();
        let mut lines = Lines {
            file: File::open(&file).unwrap(),
            start: size as u64,
            floor: 0,
            held: Vec::new(),
            read: FIRST_READ,
        };
        assert_eq!(lines.above().is_ok(), read, "{size}");
    }

    let kept = |size: usize| {
        let mut text = HEAD_LINE.to_owned();
        for id in 0..8 {
            text += &message(id, id.checked_sub(1), &said(&"x".repeat(size / 8)));
        }
        let compaction = json!({"type":"compaction","id":"c","parentId":"e7","summary":"before","tokensBefore":1,
            "firstKeptEntryId":"e0","timestamp":"2026-01-02T03:04:05.678Z"});
        sessions(&format!("{text}{compaction}\n"))
    };
    let at = kept(MOST_KEPT / 2);
    assert_eq!(tail(&at.root, &at.file).unwrap().len(), 9);
    let at = kept(MOST_KEPT);
    assert!(tail(&at.root, &at.file).is_none());
}

#[test]
fn a_file_outside_the_sessions_folder_is_left_to_stock_to_refuse() {
    let text = format!("{HEAD_LINE}{}", message(0, None, &said("private")));
    let at = sessions(&text);
    let outside = at.root.parent().unwrap().join("chat.jsonl");
    let sibling = at.root.with_file_name("sessions-evil").join("chat.jsonl");
    std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
    for file in [&outside, &sibling] {
        std::fs::write(file, &text).unwrap();
    }
    let mut refused = vec![
        outside.clone(),
        sibling,
        at.root.join("project/../../chat.jsonl"),
        at.root.join("project/gone.jsonl"),
        at.root.join("project"),
    ];
    #[cfg(unix)]
    for (name, to) in [("out.jsonl", &outside), ("in.jsonl", &at.file)] {
        let link = at.root.join(name);
        std::os::unix::fs::symlink(to, &link).unwrap();
        refused.push(link);
    }
    refused.push(PathBuf::from("chat.jsonl"));
    for file in refused {
        assert!(header(&at.root, &file).is_none(), "{}", file.display());
        assert!(tail(&at.root, &file).is_none(), "{}", file.display());
    }
    assert!(tail(&at.root, &at.file).is_some());
}
