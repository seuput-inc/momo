//! Retain the cursor only after confirmed delivery. Nothing here is persisted.
use super::*;
use crate::sha256_hex;
use std::collections::HashSet;

fn checksum(scope: &str, keys: &[String]) -> String {
    sha256_hex(&serde_json::to_vec(&(scope, keys)).expect("string tuple"))
}

impl AgentControl {
    pub(crate) fn read_bot_memory(folder: &str) -> R<Option<String>> {
        read_text(Path::new(folder), MEMORY_FILE)
    }

    /// A cursor names positions in the masked, visible snapshot, never raw
    /// lines. The model gets positions, not hashes it cannot interpret.
    pub fn memory_delta(
        folder: &str,
        session: &str,
        memory: &str,
        previous: Option<&Value>,
    ) -> Value {
        let scope = sha256_hex(format!("{folder}\0{session}").as_bytes());
        let lines = crate::sidecar::memory_lines(memory);
        let keys: Vec<_> = lines.iter().map(|s| sha256_hex(s.as_bytes())).collect();
        let cursor = json!({"scope":scope,"lines":keys,"checksum":checksum(&scope,&keys)});
        let full = crate::sidecar::quote_lines(&lines);
        let all = || {
            lines
                .iter()
                .enumerate()
                .map(|(i, line)| json!({"index":i,"text":line}))
                .collect::<Vec<_>>()
        };
        let snapshot =
            || json!({"snapshot":true,"added":all(),"removed":[],"cursor":cursor,"note":full});
        let Some(old) = previous
            .filter(|p| !session.is_empty() && !folder.is_empty() && p["scope"] == scope)
            .and_then(|p| {
                let raw = p["lines"].as_array()?;
                if raw.len() > crate::sidecar::memory_line_budget() + 1 {
                    return None;
                }
                let old = raw
                    .iter()
                    .map(|k| {
                        k.as_str()
                            .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
                            .map(str::to_owned)
                    })
                    .collect::<Option<Vec<_>>>()?;
                (p["checksum"] == checksum(&scope, &old)).then_some(old)
            })
        else {
            return snapshot();
        };
        if old == keys {
            return json!({"snapshot":false,"added":[],"removed":[],"note":null,"cursor":cursor});
        }
        let before: HashSet<_> = old.iter().collect();
        let after: HashSet<_> = keys.iter().collect();
        // A multiset diff cannot disambiguate repeated occurrences or
        // reorder retained rows. Check even mixed moves and edits.
        if before.len() != old.len()
            || after.len() != keys.len()
            || !old
                .iter()
                .filter(|k| after.contains(k))
                .eq(keys.iter().filter(|k| before.contains(k)))
        {
            return snapshot();
        }
        let added: Vec<_> = keys
            .iter()
            .enumerate()
            .filter(|(_, k)| !before.contains(k))
            .map(|(i, _)| json!({"index":i,"text":lines[i]}))
            .collect();
        let mut removed = Vec::new();
        let mut positions = Vec::new();
        for (i, key) in old.iter().enumerate() {
            if !after.contains(key) {
                removed.push(key);
                positions.push(i);
            }
        }
        let patch = json!({"removed":positions,"added":added}).to_string();
        let label = "[Momo: MEMORY.md notes only. Remove old indices, then insert at new indices (zero-based).]";
        let fence = patch
            .split(|c| c != '>')
            .map(str::len)
            .max()
            .unwrap_or(0)
            .saturating_add(1)
            .max(3);
        let note = format!(
            "{label}\n{}\n{patch}\n{}",
            "<".repeat(fence),
            ">".repeat(fence)
        );
        if note.len() >= full.len() {
            return snapshot();
        }
        json!({"snapshot":false,"added":added,"removed":removed,"cursor":cursor,"note":note})
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_new_or_changed_lines_until_a_reset_or_new_session() {
        let delta = AgentControl::memory_delta;
        let base = "one ".repeat(80);
        let first = delta("a", "s", &format!("{base}\ntwo"), None);
        assert_eq!(first["snapshot"], true);
        assert_eq!(first["added"].as_array().unwrap().len(), 2);
        let previous = Some(&first["cursor"]);
        let same = delta("a", "s", &format!("{base}\ntwo"), previous);
        assert_eq!(same["added"], json!([]));
        assert_eq!(same["removed"], json!([]));
        let next = delta("a", "s", &format!("new\n{base}\nchanged"), previous);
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

    #[test]
    fn ambiguous_or_corrupt_and_oversize_changes_are_bounded_snapshots() {
        let delta = |memory: &str, cursor: Option<&Value>| {
            AgentControl::memory_delta("folder", "s", memory, cursor)
        };
        let base = "유지 ".repeat(80);
        let initial = delta(&format!("{base}\na\nb"), None);
        let duplicate = delta(&format!("{base}\na\na"), None);
        let mut corrupt = initial["cursor"].clone();
        corrupt["lines"][0] = json!("a".repeat(64));
        for next in [
            delta(&format!("{base}\nb\na"), Some(&initial["cursor"])),
            delta(&format!("b\n{base}\nc"), Some(&initial["cursor"])),
            delta(&format!("{base}\na"), Some(&duplicate["cursor"])),
            delta(&format!("{base}\na"), Some(&corrupt)),
            delta("small", Some(&initial["cursor"])),
            delta(
                &format!("{}\n{}", base, "\"🚀".repeat(5000)),
                Some(&initial["cursor"]),
            ),
        ] {
            assert_eq!(next["snapshot"], true);
            assert_eq!(next["removed"], json!([]));
            assert!(
                next["note"].as_str().unwrap().len()
                    <= crate::agent::backends::context_compiler::BUDGETS.memory
            );
        }
        let secret = delta(
            "-----BEGIN PRIVATE KEY-----\nnever-show\n-----END PRIVATE KEY-----",
            None,
        );
        assert!(!secret.to_string().contains("never-show"));
    }
}
