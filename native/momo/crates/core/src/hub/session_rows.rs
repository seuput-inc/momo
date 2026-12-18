//! Changes to a published session catalog or roster. Callers supply rows in display order.

use serde_json::Value;
use std::collections::HashMap;

pub(super) struct RowDelta {
    /// Only the mirror needs the prior index of each equal row to reuse that object.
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

pub(super) fn diff(before: &[Value], after: &[Value], key: &str, mirror: bool) -> RowDelta {
    let mut old = HashMap::with_capacity(before.len());
    old.extend(
        before
            .iter()
            .enumerate()
            .filter_map(|(i, row)| Some((row[key].as_str()?, i))),
    );
    let mut prior = Vec::with_capacity(if mirror { after.len() } else { 0 });
    let mut set = Vec::new();
    for (i, row) in after.iter().enumerate() {
        let same = row[key]
            .as_str()
            .and_then(|id| old.remove(id))
            .filter(|&index| before[index] == *row);
        if mirror {
            prior.push(same);
        }
        if same.is_none() {
            set.push(i);
        }
    }
    let mut remove = Vec::with_capacity(old.len());
    // Most refreshes have no removals. Preserve the previous display order
    // when there are any, stopping once every removed path is accounted for.
    for row in before {
        if old.is_empty() {
            break;
        }
        if let Some(id) = row[key].as_str()
            && old.remove(id).is_some()
        {
            remove.push(id.to_owned());
        }
    }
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
        let delta = diff(&before, &after, "path", true);
        assert_eq!(delta.prior, [None, None, Some(3)]);
        assert_eq!(delta.set, [0, 1]);
        assert_eq!(delta.remove, ["z", "a"]);
        let desktop = diff(&before, &after, "path", false);
        assert!(desktop.prior.is_empty());
        assert_eq!(desktop.set, delta.set);
        assert_eq!(desktop.remove, delta.remove);
        assert!(diff(&after, &after, "path", false).is_empty());
    }
}
