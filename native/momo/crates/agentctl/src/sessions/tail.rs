//! What `sessions.tail` answers: a stored session's newest rows, small enough for a phone's link, for a tab to paint
//! until its agent answers. The renderer keeps them as a guess (`src/renderer/lib/transcript-snapshot.ts`).
use serde_json::Value;

/// As many rows as the renderer keeps of a transcript it saw (`TRANSCRIPT_SNAPSHOT_MESSAGES`).
pub(super) const ROWS: usize = 120;
const BYTES: usize = 200 * 1024;

/// The newest of `rows` that fit, without picture bytes: the live page brings those. A newest row longer than the budget
/// comes alone, unless it is out of all proportion.
pub(super) fn newest(rows: Vec<Value>) -> Vec<Value> {
    let mut kept = Vec::new();
    let mut size = 0;
    for mut row in rows.into_iter().rev().take(ROWS) {
        drop_pictures(&mut row);
        size += row.to_string().len();
        if size > BYTES && (!kept.is_empty() || size > BYTES * 4) {
            break;
        }
        kept.push(row);
    }
    kept.reverse();
    kept
}

fn drop_pictures(row: &mut Value) {
    for block in row["content"].as_array_mut().into_iter().flatten() {
        if block["type"] == "image"
            && let Some(fields) = block.as_object_mut()
        {
            fields.remove("data");
        }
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

        let long = "x".repeat(BYTES / 4);
        let kept = newest((0..20).map(|at| row(at, &long)).collect());
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[2]["timestamp"], 19);
    }

    #[test]
    fn a_long_newest_row_comes_alone_and_a_huge_one_not_at_all() {
        let kept = newest(vec![row(0, "above"), row(1, &"x".repeat(BYTES * 2))]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["timestamp"], 1);
        assert!(newest(vec![row(0, &"x".repeat(BYTES * 5))]).is_empty());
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
