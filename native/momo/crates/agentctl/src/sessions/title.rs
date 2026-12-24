//! The ownership stamp and automatic title from the append-only journal. The first-line title slot gates title
//! display. The bot stamp also applies to unnamed sessions.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::LazyLock;

use memchr::memmem::Finder;
use serde_json::Value;

use crate::fs::order::js_trim;

const SLOT_BYTES: usize = 2048;
const CHUNK_BYTES: usize = 1024 * 1024;
const AUTO_ENTRY: &str = "momo.auto-title";
static BOT: LazyLock<Finder> = LazyLock::new(|| Finder::new("\"momo.bot\""));
static TITLES: LazyLock<[Finder; 2]> =
    LazyLock::new(|| ["\"title_change\"", AUTO_ENTRY].map(Finder::new));

#[derive(Default)]
pub(super) struct TitleScan {
    size: u64,
    // An unfinished line is reread from here, including any unfinished UTF-8 character.
    offset: u64,
    typed_slot: bool,
    pub(super) bot_id: Option<String>,
    typed: Option<String>,
    automatic: Option<String>,
}

impl TitleScan {
    pub(super) fn shown(&self) -> Option<&str> {
        if !self.typed_slot {
            return None;
        }
        let typed = self.typed.as_deref()?;
        self.automatic
            .as_deref()
            .filter(|s| js_trim(s) != js_trim(typed))
    }

    /// Whether `bytes` may hold an entry this reads. The names are ASCII, so the bytes say what the text would.
    fn speaks(&self, bytes: &[u8]) -> bool {
        BOT.find(bytes).is_some()
            || self.typed_slot && TITLES.iter().any(|name| name.find(bytes).is_some())
    }

    fn entry(&mut self, bytes: &[u8]) {
        if !self.speaks(bytes) {
            return;
        }
        let line = String::from_utf8_lossy(bytes);
        let Ok(mut entry) = serde_json::from_str::<Value>(&line) else {
            return;
        };
        match entry["type"].as_str() {
            Some("custom") if entry["customType"] == "momo.bot" => {
                self.bot_id = entry["data"]["bot"]["id"].as_str().map(str::to_owned);
            }
            Some("title_change") => {
                let automatic = entry["source"] == "auto" || entry["trigger"] == "momo-auto";
                let title = take_title(&mut entry);
                if automatic {
                    self.typed = None;
                    if title.is_some() {
                        self.automatic = title;
                    }
                } else {
                    self.typed = title;
                }
            }
            Some("custom") if entry["customType"] == AUTO_ENTRY => {
                if let Some(title) = entry.get_mut("data").and_then(take_title) {
                    self.automatic = Some(title);
                }
            }
            _ => {}
        }
    }
}

fn take_title(entry: &mut Value) -> Option<String> {
    match entry.get_mut("title")?.take() {
        Value::String(s) if !s.is_empty() => Some(s),
        _ => None,
    }
}

pub(super) fn read_title(
    file: &mut File,
    size: u64,
    previous: Option<TitleScan>,
) -> io::Result<Option<TitleScan>> {
    file.rewind()?;
    let mut head = [0; SLOT_BYTES];
    let limit = size.min(SLOT_BYTES as u64) as usize;
    let n = file.read(&mut head[..limit])?;
    let first = head[..n].split(|&b| b == b'\n').next().unwrap_or_default();
    let typed_slot = serde_json::from_str::<Value>(&String::from_utf8_lossy(first))
        .is_ok_and(|v| v["type"] == "title" && v["source"] == "user");

    // The caller has already served unchanged stamps. A changed stamp at equal size can be a rewrite.
    let mut scan = previous.filter(|s| s.size < size).unwrap_or_default();
    scan.size = size;
    scan.typed_slot = typed_slot;
    file.seek(SeekFrom::Start(scan.offset))?;
    let unread = size - scan.offset;
    let mut reader =
        BufReader::with_capacity(unread.min(CHUNK_BYTES as u64) as usize, file.take(unread));
    let mut carry = Vec::new();
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        let consumed = chunk.len();
        let mut lines = chunk;
        if !carry.is_empty() {
            let end = memchr::memchr(b'\n', chunk).map_or(chunk.len(), |at| at + 1);
            carry.extend_from_slice(&chunk[..end]);
            lines = &chunk[end..];
            if carry.ends_with(b"\n") {
                scan.offset += carry.len() as u64;
                scan.entry(&carry);
                carry.clear();
            }
        }
        let (whole, rest) = lines.split_at(memchr::memrchr(b'\n', lines).map_or(0, |at| at + 1));
        scan.offset += whole.len() as u64;
        // Nearly every piece of a journal is conversation alone. Taking each of its lines apart was most of the 4 s
        // the first list of a run took for 3,000 sessions (#1009).
        if scan.speaks(whole) {
            for line in whole.split_inclusive(|&b| b == b'\n') {
                scan.entry(line);
            }
        }
        carry.extend_from_slice(rest);
        reader.consume(consumed);
    }
    Ok(Some(scan))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    const SLOT: &str = "{\"type\":\"title\",\"source\":\"user\"}\n";
    const TYPED: &str = "{\"type\":\"title_change\",\"title\":\"Mine\"}\n";

    struct Journal(PathBuf);

    impl Journal {
        fn new() -> Self {
            Self(crate::fs::disk::make_temp_dir("momo-title-").unwrap())
        }

        fn file(&self, data: &[u8]) -> File {
            let path = self.0.join("session.jsonl");
            fs::write(&path, data).unwrap();
            File::open(path).unwrap()
        }

        fn scan(&self, text: &str, previous: Option<TitleScan>) -> Option<TitleScan> {
            read_title(&mut self.file(text.as_bytes()), text.len() as u64, previous).unwrap()
        }
    }

    impl Drop for Journal {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn beside(s: &str) -> String {
        format!(
            "{}\n",
            json!({"type":"custom", "customType":"momo.auto-title", "data":{"title":s}})
        )
    }

    /// Pieces of conversation are passed over whole, so an entry must be found wherever in its piece it lies.
    #[test]
    fn finds_an_entry_wherever_the_read_pieces_end() {
        let dir = Journal::new();
        let said =
            |bytes: usize| format!("{}\n", json!({"type":"message","text":"x".repeat(bytes)}));
        let bot = "{\"type\":\"custom\",\"customType\":\"momo.bot\",\"data\":{\"bot\":{\"id\":\"ada\"}}}\n";
        let title = beside("found");
        for before in [0, 1, title.len() - 1, title.len(), title.len() + 1, 5000] {
            let lead = CHUNK_BYTES - before - SLOT.len() - TYPED.len() - said(0).len();
            let text = [
                SLOT,
                TYPED,
                &said(lead),
                &title,
                &said(CHUNK_BYTES * 2 + 17),
                bot,
                &said(9),
            ]
            .concat();
            let scan = dir.scan(&text, None).unwrap();
            assert_eq!(scan.shown(), Some("found"), "{before}");
            assert_eq!(scan.bot_id.as_deref(), Some("ada"));
            assert_eq!(scan.offset, text.len() as u64);
        }
    }

    #[test]
    fn resumes_at_the_last_newline_even_inside_a_utf8_character() {
        let dir = Journal::new();
        let prefix = format!("{SLOT}{TYPED}{}", beside("old"));
        let text = format!("{prefix}{}", beside("한국어"));
        let mut file = dir.file(text.as_bytes());
        let mut previous = None;
        for end in [text.find('한').unwrap() + 1, text.len() - 1, text.len()] {
            let scan = read_title(&mut file, end as u64, previous)
                .unwrap()
                .unwrap();
            let expected = if end == text.len() {
                "한국어"
            } else {
                "old"
            };
            assert_eq!(scan.shown(), Some(expected));
            previous = Some(scan);
        }
    }

    #[test]
    fn decodes_a_character_split_across_two_read_chunks() {
        let dir = Journal::new();
        let custom = beside("🚲");
        let pad = CHUNK_BYTES - 1 - SLOT.len() - TYPED.len() - custom.find('🚲').unwrap();
        let text = format!("{SLOT}{TYPED}{}{custom}", " ".repeat(pad));
        assert_eq!(dir.scan(&text, None).unwrap().shown(), Some("🚲"));
    }

    #[test]
    fn rescans_replacements_and_rechecks_the_slot_on_growth() {
        let dir = Journal::new();
        let mut previous = None;
        for title in ["first", "other", "new"] {
            let text = format!("{SLOT}{TYPED}{}", beside(title));
            previous = dir.scan(&text, previous);
            assert_eq!(previous.as_ref().unwrap().shown(), Some(title));
        }
        let automatic_slot = SLOT.replace("user", "auto");
        let text = format!("{automatic_slot}{TYPED}{}", beside("much longer"));
        assert!(dir.scan(&text, previous).unwrap().shown().is_none());
        assert!(
            dir.scan(&format!("{}{SLOT}", " ".repeat(SLOT_BYTES)), None)
                .unwrap()
                .shown()
                .is_none()
        );
    }

    #[test]
    fn compares_only_nonempty_titles_using_javascript_trim_and_preserves_the_text() {
        let dir = Journal::new();
        let mut text = SLOT.to_owned();
        let mut previous = None;
        for (line, shown) in [
            (
                r#"{"type":"title_change","source":"auto","title":"Stock"}"#,
                None,
            ),
            (TYPED.trim_end(), Some("Stock")),
            (
                r#"{"type":"title_change","source":"user","trigger":"momo-auto","title":"Bridge"}"#,
                None,
            ),
            (TYPED.trim_end(), Some("Bridge")),
            (
                r#"{"type":"custom","customType":"momo.auto-title","data":{"title":"\ufeffMine "}}"#,
                None,
            ),
            (
                r#"{"type":"custom","customType":"momo.auto-title","data":{"title":"\u0085Mine "}}"#,
                Some("\u{85}Mine "),
            ),
            (
                r#"{"type":"custom","customType":"momo.auto-title","data":{"title":""}}"#,
                Some("\u{85}Mine "),
            ),
            (
                r#"{"type":"title_change","source":"auto","title":""}"#,
                None,
            ),
            (TYPED.trim_end(), Some("\u{85}Mine ")),
            (r#"{"type":"title_change","title":42}"#, None),
        ] {
            text.push_str(line);
            text.push('\n');
            previous = dir.scan(&text, previous);
            assert_eq!(previous.as_ref().unwrap().shown(), shown);
        }
    }
}
