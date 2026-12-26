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

    /// Preserve manual lines and Markdown. Consider current dated notes next,
    /// newest first, then blank separators if there is still room.
    pub(crate) fn memory_order(masked: &str) -> (Vec<usize>, usize) {
        let date = crate::clock::iso(crate::clock::wall_ms());
        let mut dated = facts(masked);
        dated.retain(|f| f.date.is_some_and(curator::valid_date));
        let mut order = Vec::new();
        let mut blanks = Vec::new();
        let mut dates = dated.iter().map(|f| f.index).peekable();
        for (index, line) in masked.lines().enumerate() {
            if dates.next_if_eq(&index).is_none() {
                if line.trim().is_empty() {
                    blanks.push(index);
                } else {
                    order.push(index);
                }
            }
        }
        let pinned = order.len();
        let stale = curator::stale_facts(&mut dated, &date[..10]);
        order.extend(
            dated
                .iter()
                .rev()
                .map(|f| f.index)
                .filter(|i| !stale.contains_key(i)),
        );
        order.extend(blanks);
        (order, pinned)
    }

    /// A cursor names positions in the masked, visible snapshot, never raw
    /// lines. The model gets positions, not hashes it cannot interpret.
    pub fn memory_delta(
        folder: &str,
        session: &str,
        memory: &str,
        previous: Option<&Value>,
    ) -> Value {
        Self::memory_update(folder, session, memory, previous).0
    }

    /// When sending a patch, keep the corresponding complete note available
    /// for stateless requests. Use the exact same masked, dated, bounded rows.
    /// This second value never goes into the delta or the bridge response.
    pub(crate) fn memory_update(
        folder: &str,
        session: &str,
        memory: &str,
        previous: Option<&Value>,
    ) -> (Value, Option<String>) {
        let scope = sha256_hex(format!("{folder}\0{session}").as_bytes());
        let lines = crate::sidecar::memory_lines(memory);
        let keys: Vec<_> = lines.iter().map(|s| sha256_hex(s.as_bytes())).collect();
        let cursor = json!({"scope":scope,"lines":keys,"checksum":checksum(&scope,&keys)});
        let old = previous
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
            });
        if old.as_ref() == Some(&keys) {
            return (
                json!({"snapshot":false,"added":[],"removed":[],"note":null,"cursor":cursor}),
                None,
            );
        }
        let full = crate::sidecar::quote_lines(&lines);
        let snapshot = || {
            let added = lines
                .iter()
                .enumerate()
                .map(|(i, line)| json!({"index":i,"text":line}))
                .collect::<Vec<_>>();
            (
                json!({"snapshot":true,"added":added,"removed":[],"cursor":cursor,"note":full}),
                None,
            )
        };
        let Some(old) = old else {
            return snapshot();
        };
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
        (
            json!({"snapshot":false,"added":added,"removed":removed,"cursor":cursor,"note":note}),
            Some(full),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_current_dated_notes_reach_the_snapshot_and_delta_cursor() {
        let base = "owner note ".repeat(50);
        let first = format!("{base}\n- 2025-02-01 Fact(mode): solo\n- 2025-02-02 release");
        let previous = AgentControl::memory_delta("a", "s", &first, None);
        let memory = format!(
            "{first}\n- 2025-02-03 Fact(mode): team\n- 2025-02-03 Fact(mode): duo\n\
             - 2025-02-02 Fact(mode): older at the end\n- 2025-02-04 release\n\
             - 2025-02-03 demo [expires=2025-02-10]\n- 2025-01-01 Fact(host): old\n\
             - 2025-02-04 Fact(host): temp [expires=2025-03-01]"
        );
        let snapshot = AgentControl::memory_delta("a", "s", &memory, None);
        let current = json!([
            {"index":1,"text":"- 2025-02-03 Fact(mode): duo"},
            {"index":2,"text":"- 2025-02-04 release"}
        ]);
        assert_eq!(snapshot["cursor"]["lines"].as_array().unwrap().len(), 3);
        assert_eq!(
            &snapshot["added"].as_array().unwrap()[1..],
            current.as_array().unwrap()
        );
        let delta = AgentControl::memory_delta("a", "s", &memory, Some(&previous["cursor"]));
        assert_eq!(delta["snapshot"], false);
        assert_eq!(delta["cursor"], snapshot["cursor"]);
        assert_eq!(delta["added"], current);
        assert!(
            delta["note"]
                .as_str()
                .unwrap()
                .contains("\"removed\":[1,2]")
        );
        for stale in ["solo", "team", "older at the end", "demo", "Fact(host)"] {
            for result in [&snapshot, &delta] {
                assert!(!result.to_string().contains(stale), "{stale}");
            }
        }
        let again = AgentControl::memory_delta(
            "a",
            "s",
            &memory.replace("solo", "unused"),
            Some(&delta["cursor"]),
        );
        assert_eq!(again["note"], Value::Null);
    }

    #[test]
    fn a_replay_after_an_edit_is_the_bounded_snapshot_of_the_same_read() {
        let protected = format!(
            "Owner: {}\n- 2025-01-01 Rule: preserve this",
            "유".repeat(5000)
        );
        let old = format!(
            "{protected}\nremoved line\n- 2025-01-01 Fact(mode): solo\n- 2025-01-01 Fact(task): done"
        );
        let new = format!(
            "{protected}\n- 2025-01-01 Fact(mode): solo\n- 2025-01-02 Fact(mode): team\n- 2025-01-01 Fact(task): done\n- 2025-01-02 Fact(task): temp [expires=2025-01-03]\ntoken=private_value"
        );
        let initial = AgentControl::memory_delta("bot", "session", &old, None);
        let cursor = Some(&initial["cursor"]);
        let (patch, replay) = AgentControl::memory_update("bot", "session", &new, cursor);
        assert_eq!(
            patch,
            AgentControl::memory_delta("bot", "session", &new, cursor)
        );
        assert_eq!(patch["snapshot"], false);
        assert_eq!(patch["removed"].as_array().unwrap().len(), 3);
        let replay = replay.unwrap();
        let fresh = AgentControl::memory_delta("bot", "replacement", &new, None);
        assert_eq!(fresh["note"], replay);
        assert!(replay.len() <= crate::agent::backends::context_compiler::BUDGETS.memory);
        assert!(replay.contains(&protected) && replay.contains("Fact(mode): team"));
        for stale in ["removed line", "solo", "Fact(task)", "private_value"] {
            assert!(!replay.contains(stale) && !patch.to_string().contains(stale));
        }
        let (same, replay) =
            AgentControl::memory_update("bot", "session", &new, Some(&patch["cursor"]));
        assert!(same["note"].is_null() && replay.is_none());
    }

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
