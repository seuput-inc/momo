//! The newest rows of a journal without replaying the conversation above them: what a tab shows while its agent starts.
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

use super::super::AgentError;
use super::index::{Indexed, Replay};
use super::{JournalFiles, JournalSnapshot, JournalStamp, JournalStore, journal_io, read_journal};

const WINDOW: u64 = 512 * 1024;
/// One row alone can fill the first window (a long command's output): each wider one is four times as long.
const WIDEST: u64 = 8 * 1024 * 1024;
/// About a screen of a working transcript. A window that holds fewer rows is widened.
const ENOUGH: usize = 40;

impl JournalStore {
    /// `catalog_history` of the journal's end, by the same replay rules: at least [`ENOUGH`] messages while they lie in
    /// the last [`WIDEST`] bytes. The settings of a snapshot that is no whole journal (its mail, usage, open turn) are not
    /// the session's.
    pub fn catalog_tail(&self, id: &str) -> Result<JournalSnapshot, AgentError> {
        journal_io(|| {
            let (header, mut file, len) = {
                let _guard = JournalFiles::enter(&self.path_for(id)?)?;
                let (header, file) = self.verified_catalog_file(id)?;
                let len = JournalStamp::of(&file.metadata()?).len;
                (header, file, len)
            };
            let mut window = WINDOW;
            loop {
                let start = len.saturating_sub(window);
                let mut read = Indexed::empty(id);
                // The replay cleans a reply by the backend the header names, which lies above the cut.
                read.snapshot.backend = Some(header.backend);
                read.snapshot.cwd.clone_from(&header.cwd);
                // The byte before the cut decides whether the cut is a line start already.
                let from = start.saturating_sub(1);
                file.seek(SeekFrom::Start(from))?;
                let mut input = BufReader::new((&mut file).take(len - from));
                if start > 0 {
                    input.read_until(b'\n', &mut Vec::new())?;
                }
                let snapshot = read_journal(&self.root, id, input, Replay::History, read)?
                    .0
                    .snapshot;
                if start == 0 || snapshot.messages.len() >= ENOUGH || window >= WIDEST {
                    return Ok(snapshot);
                }
                window *= 4;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{JournalEntry, JournalHeader};
    use super::*;
    use crate::agent::backends::direct_api::ConversationMessage;
    use crate::agent::types::{BackendId, DirectApiProvider};

    fn store(rows: impl Iterator<Item = String>) -> (tempfile::TempDir, JournalStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = JournalStore::new(dir.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let path = store
            .create_new(&JournalHeader::new("long", backend))
            .unwrap();
        let mut bytes = std::fs::read(&path).unwrap();
        for (at, text) in rows.enumerate() {
            let entry = JournalEntry::Message {
                seq: at as u64 + 1,
                timestamp_ms: at as u64 + 1,
                message: ConversationMessage::user(text),
            };
            serde_json::to_writer(&mut bytes, &entry).unwrap();
            bytes.push(b'\n');
        }
        std::fs::write(path, bytes).unwrap();
        (dir, store)
    }

    fn check(store: &JournalStore) -> (usize, usize) {
        let whole = store.catalog_history("long").unwrap();
        let end = store.catalog_tail("long").unwrap();
        let cut = whole.messages.len() - end.messages.len();
        assert_eq!(end.messages, whole.messages[cut..]);
        assert_eq!(end.message_timestamps, whole.message_timestamps[cut..]);
        assert_eq!(end.backend, whole.backend);
        assert!(!end.recovered_corrupt_tail);
        (end.messages.len(), whole.messages.len())
    }

    #[test]
    fn a_short_journal_is_read_whole_and_a_long_one_from_its_end_wherever_the_cut_falls() {
        assert_eq!(
            check(&store((0..5).map(|at| format!("row {at}"))).1),
            (5, 5)
        );
        // The cut moves by a byte a time through a line of three-byte letters.
        for shift in 0..4 {
            let rows = (0..3000).map(|at| {
                format!(
                    "{at} {}{}",
                    "한글".repeat(60),
                    "x".repeat(if at == 2999 { shift } else { 0 })
                )
            });
            let (end, whole) = check(&store(rows).1);
            assert!((ENOUGH..whole / 2).contains(&end), "{end} of {whole}");
        }
    }

    #[test]
    fn long_rows_widen_the_window_until_a_screen_of_them_is_read() {
        let (end, whole) = check(&store((0..200).map(|_| "x".repeat(40 * 1024))).1);
        assert!((ENOUGH..whole).contains(&end), "{end} of {whole}");
    }
}
