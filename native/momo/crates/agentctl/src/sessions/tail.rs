//! What `sessions.tail` answers: a stored session's newest rows, small enough for a phone's link, for a tab to paint
//! until its agent answers. The renderer keeps them as a guess (`src/renderer/lib/transcript-snapshot.ts`).
use serde_json::Value;

/// As many rows as the renderer keeps of a transcript it saw (`TRANSCRIPT_SNAPSHOT_MESSAGES`).
pub(super) const ROWS: usize = 120;
const BYTES: usize = 200 * 1024;
/// What a text keeps, its end, in a row that does not fit whole: the reader stands at the end of the transcript.
const TEXT: usize = 16 * 1024;

/// The newest rows that fit in [`BYTES`], without picture bytes and with the long texts of a row that would not fit cut:
/// the live page brings those. A newest row longer than the budget once left nothing to paint until the agent had
/// started.
#[derive(Default)]
pub(super) struct Newest {
    /// Newest first.
    kept: Vec<Value>,
    size: usize,
}

impl Newest {
    /// Takes the row above the last one; false once there is no room for another.
    pub(super) fn push(&mut self, mut row: Value) -> bool {
        if self.kept.len() == ROWS {
            return false;
        }
        drop_pictures(&mut row);
        // The comma between two rows, or the brackets around them.
        let mut len = row.to_string().len() + 1;
        if self.size + len >= BYTES {
            cut_texts(&mut row);
            len = row.to_string().len() + 1;
        }
        self.size += len;
        if self.size >= BYTES {
            return false;
        }
        self.kept.push(row);
        self.kept.len() < ROWS
    }

    /// In the order of the conversation.
    pub(super) fn rows(mut self) -> Vec<Value> {
        self.kept.reverse();
        self.kept
    }
}

/// [`Newest`] of `rows`, which are in the order of the conversation.
pub(super) fn newest(rows: Vec<Value>) -> Vec<Value> {
    let mut newest = Newest::default();
    for row in rows.into_iter().rev() {
        if !newest.push(row) {
            break;
        }
    }
    newest.rows()
}

pub(super) fn drop_pictures(row: &mut Value) {
    for block in row["content"].as_array_mut().into_iter().flatten() {
        if block["type"] == "image"
            && let Some(fields) = block.as_object_mut()
        {
            fields.remove("data");
        }
    }
}

fn cut_texts(value: &mut Value) {
    match value {
        Value::String(text) if text.len() > TEXT => {
            *text = format!("…{}", &text[text.ceil_char_boundary(text.len() - TEXT)..]);
        }
        Value::Array(items) => items.iter_mut().for_each(cut_texts),
        Value::Object(fields) => fields.values_mut().for_each(cut_texts),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(at: usize, text: &str) -> Value {
        json!({"role":"user","timestamp":at,"content":[{"type":"text","text":text}]})
    }

    #[test]
    fn the_newest_rows_come_in_order_within_the_row_and_byte_budget() {
        let kept = newest((0..500).map(|at| row(at, "short")).collect());
        assert_eq!(kept.len(), ROWS);
        assert_eq!(kept[0]["timestamp"], 380);
        assert_eq!(kept[ROWS - 1]["timestamp"], 499);

        // Three whole rows, then as many cut ones as still fit.
        let long = "x".repeat(BYTES / 4);
        let kept = newest((0..20).map(|at| row(at, &long)).collect());
        assert_eq!(kept.len(), 6);
        assert_eq!(kept[5]["timestamp"], 19);
        let text = |at: usize| kept[at]["content"][0]["text"].as_str().unwrap().len();
        assert_eq!((text(5), text(2)), (long.len(), TEXT + "…".len()));
    }

    #[test]
    fn a_newest_row_longer_than_the_budget_shows_its_end() {
        for (letter, over) in [("x", 0), ("x", 1), ("x", BYTES), ("한", 0), ("한", 1)] {
            let text = format!("{}{}the end", letter.repeat(BYTES), "y".repeat(over));
            let kept = newest(vec![row(0, "above"), row(1, &text)]);
            assert!(Value::Array(kept.clone()).to_string().len() <= BYTES);
            assert_eq!(kept.len(), 2);
            let shown = kept[1]["content"][0]["text"].as_str().unwrap();
            assert!(shown.starts_with('…') && shown.ends_with("the end"));
        }
        // Rows are never skipped: the ones above a row that no cut fits would read as the end.
        let many = json!({"role":"user","content":vec![json!({"type":"text","text":"x".repeat(TEXT)});20]});
        assert!(newest(vec![row(0, "above"), many]).is_empty());
    }

    #[test]
    fn picture_bytes_stay_behind() {
        let picture = json!({"role":"user","content":[
            {"type":"text","text":"look"},
            {"type":"image","mimeType":"image/png","data":"x".repeat(BYTES * 8)}]});
        assert_eq!(
            newest(vec![picture])[0]["content"][1],
            json!({"type":"image","mimeType":"image/png"})
        );
    }
}
