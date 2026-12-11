//! Changes to a published session catalog or roster. Callers supply rows in display order.

use serde_json::Value;
use std::collections::HashMap;

pub(super) struct RowDelta {
    /// For each new row, its equal row in the previous copy. Main can reuse that exact object.
    pub prior: Vec<Option<usize>>,
    /// Changed rows in the new copy, in display order.
    pub set: Vec<usize>,
    pub remove: Vec<String>,
}

impl RowDelta {
    pub fn is_empty(&self) -> bool {
        self.set.is_empty() && self.remove.is_empty()
    }
}

pub(super) fn diff(before: &[Value], after: &[Value], key: &str) -> RowDelta {
    let mut old: HashMap<_, _> = before
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some((row[key].as_str()?, i)))
        .collect();
    let mut prior = Vec::with_capacity(after.len());
    let mut set = Vec::new();
    for (i, row) in after.iter().enumerate() {
        let same = row[key]
            .as_str()
            .and_then(|id| old.remove(id))
            .filter(|&index| before[index] == *row);
        prior.push(same);
        if same.is_none() {
            set.push(i);
        }
    }
    let remove = before
        .iter()
        .filter_map(|row| row[key].as_str())
        .filter(|id| old.remove(*id).is_some())
        .map(str::to_owned)
        .collect();
    RowDelta { prior, set, remove }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn publishes_changed_rows_in_new_order_and_removals_in_old_order() {
        let before = [
            json!({"path":"z"}),
            json!({"path":"b","value":null}),
            json!({"path":"a"}),
            json!({"path":"c","value":1}),
        ];
        let after = [
            json!({"path":"n"}),
            json!({"path":"b"}),
            json!({"value":1,"path":"c"}),
        ];
        let delta = diff(&before, &after, "path");
        assert_eq!(delta.prior, [None, None, Some(3)]);
        assert_eq!(delta.set, [0, 1]);
        assert_eq!(delta.remove, ["z", "a"]);
        assert!(diff(&after, &after, "path").is_empty());
    }
}
