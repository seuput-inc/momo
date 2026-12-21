//! The caller retains the returned cursor only after successful injection. A lost
//! turn, compaction or reset passes None. No prompt text is stored in a cursor.
use super::*;
use crate::sha256_hex;

impl AgentControl {
    /// Diff the same bounded MEMORY.md section that a lane would otherwise resend.
    /// Each inserted line carries its index in the new section. Drop removed
    /// fingerprints first, then insert in order. Unchanged lines have no payload.
    pub fn memory_delta(
        folder: &str,
        session: &str,
        memory: &str,
        previous: Option<&Value>,
    ) -> Value {
        let scope = sha256_hex(format!("{folder}\0{session}").as_bytes());
        let old = previous
            .filter(|p| !session.is_empty() && !folder.is_empty() && p["scope"] == scope)
            .and_then(|p| serde_json::from_value::<Vec<String>>(p["lines"].clone()).ok());
        let lines = memory
            .trim_end()
            .lines()
            .take(crate::sidecar::memory_line_budget())
            .map(String::from)
            .collect::<Vec<_>>();
        let lines = crate::redact::secret_lines(&lines);
        let keys: Vec<_> = lines.iter().map(|s| sha256_hex(s.as_bytes())).collect();
        let mut counts = HashMap::new();
        for key in old.iter().flatten() {
            *counts.entry(key).or_insert(0usize) += 1;
        }
        let mut additions = Vec::new();
        for (index, key) in keys.iter().enumerate() {
            if let Some(count) = counts.get_mut(key)
                && *count > 0
            {
                *count -= 1;
            } else {
                additions.push(json!({"index":index,"text":lines[index]}));
            }
        }
        let mut removed = Vec::new();
        for key in old.iter().flatten() {
            if let Some(count) = counts.get_mut(key)
                && *count > 0
            {
                *count -= 1;
                removed.push(key);
            }
        }
        json!({"snapshot":old.is_none(),"added":additions,"removed":removed,
            "cursor":{"scope":scope,"lines":keys}})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_or_changed_lines_until_a_reset_or_new_session() {
        let delta = AgentControl::memory_delta;
        let first = delta("a", "s", "one\ntwo", None);
        assert_eq!(first["snapshot"], true);
        assert_eq!(first["added"].as_array().unwrap().len(), 2);
        let previous = Some(&first["cursor"]);
        let same = delta("a", "s", "one\ntwo", previous);
        assert_eq!(same["added"], json!([]));
        assert_eq!(same["removed"], json!([]));
        let next = delta("a", "s", "new\none\nchanged", previous);
        assert_eq!(
            next["added"],
            json!([{"index":0,"text":"new"},{"index":2,"text":"changed"}])
        );
        assert_eq!(next["removed"], json!([first["cursor"]["lines"][1]]));
        for reset in [
            delta("b", "s", "one", previous),
            delta("a", "t", "one", previous),
            delta("a", "s", "one", None),
        ] {
            assert_eq!(reset["snapshot"], true);
            assert_eq!(reset["added"].as_array().unwrap().len(), 1);
        }
    }
}
