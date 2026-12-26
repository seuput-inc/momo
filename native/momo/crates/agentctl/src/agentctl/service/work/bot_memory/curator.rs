//! The control tool owns no second store. Every write compares against the original
//! MEMORY.md and files displaced facts before replacing it, like memory_tidy.
use super::super::bot_files::{FILE_MAX, real_bot_folder};
use super::*;
use crate::agentctl::service::text::utc_date;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum MemoryAction {
    Read,
    Add { text: String },
    Update { line: String, text: String },
    Delete { line: String },
    Curate,
}

pub(super) fn valid_date(date: &str) -> bool {
    is_date(date) && utc_date(date).is_some()
}

/// Neither the owner’s rules nor secrets (including the line under one) can move.
pub(super) fn editable_lines(memory: &str, all: &[Fact<'_>]) -> BTreeSet<usize> {
    let lines: Vec<_> = memory.lines().map(String::from).collect();
    let masked = crate::redact::secret_lines(&lines);
    let mut blocked = BTreeSet::new();
    let mut previous_secret = false;
    for (i, (raw, shown)) in lines.iter().zip(masked).enumerate() {
        if raw.trim().is_empty() {
            continue;
        }
        let secret = *raw != shown;
        if secret || previous_secret {
            blocked.insert(i);
        }
        previous_secret = secret;
    }
    all.iter()
        .filter(|fact| {
            fact.date.is_some_and(valid_date)
                && !protected_line(&fact.text)
                && !blocked.contains(&fact.index)
        })
        .map(|fact| fact.index)
        .collect()
}

/// With A then B still on disk, a decision to return to A is a new value,
/// not an idempotent add. Only consider versions the tool may actually edit.
fn superseded_value(memory: &str, all: &[Fact<'_>], text: &str) -> bool {
    let Some(key) = fact_key(text) else {
        return false;
    };
    let editable = editable_lines(memory, all);
    let versions = all.iter().filter(|f| fact_key(&f.text) == Some(key));
    versions.clone().all(|f| editable.contains(&f.index))
        && versions
            .max_by_key(|f| (f.date, f.index))
            .is_some_and(|f| f.text != text)
}

fn edit(memory: &str, action: &MemoryAction, today: &str) -> R<String> {
    use MemoryAction::*;
    let all = facts(memory);
    let target = match action {
        Update { line, .. } | Delete { line } => {
            let mut matches = all.iter().filter(|f| f.raw == line);
            let Some(fact) = matches.next() else {
                return fail("Read MEMORY.md again and name the exact dated line.");
            };
            if matches.next().is_some() || !editable_lines(memory, &all).contains(&fact.index) {
                return fail("That line is ambiguous or protected.");
            }
            Some(fact.index)
        }
        Read | Curate => return Ok(memory.to_owned()),
        Add { .. } => None,
    };
    let replacement = match action {
        Add { text } | Update { text, .. } => {
            let words = text.trim();
            if words.is_empty()
                || text.contains(['\n', '\r', '\0'])
                || fact_parts(words).0.is_some()
                || crate::redact::secret_lines(&[words.to_owned()])[0] != words
            {
                return fail("Supply one non-secret fact without its date.");
            }
            let normalized = words.split_whitespace().collect::<Vec<_>>().join(" ");
            if all
                .iter()
                .any(|fact| Some(fact.index) != target && fact.text == normalized)
                && !superseded_value(memory, &all, &normalized)
            {
                if target.is_some() {
                    return fail("That fact already exists.");
                }
                return Ok(memory.to_owned());
            }
            Some(format!("- {today} {words}"))
        }
        _ => None,
    };
    let mut next = String::new();
    for (index, line) in memory.split_inclusive('\n').enumerate() {
        if Some(index) != target {
            next.push_str(line);
        } else if let Some(raw) = &replacement {
            next.push_str(raw);
            next.push_str(if line.ends_with("\r\n") { "\r\n" } else { "\n" });
        }
    }
    if target.is_none()
        && let Some(raw) = &replacement
    {
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        next.push_str(raw);
        next.push('\n');
    }
    if let Some(raw) = replacement
        && !facts(&next).iter().any(|f| f.raw == raw)
    {
        return fail("Close the code fence in MEMORY.md first.");
    }
    Ok(next)
}

// Only an explicitly keyed, single-valued fact can supersede another.
// Never infer a contradiction from shared words, especially negation.
pub(super) fn fact_key(text: &str) -> Option<&str> {
    let (name, value) = text.strip_prefix("Fact(")?.split_once("):")?;
    (!name.trim().is_empty() && !value.trim().is_empty()).then_some(name.trim())
}

pub(super) fn expired(text: &str, today: &str) -> bool {
    text.strip_suffix(']')
        .and_then(|s| s.rsplit_once("[expires="))
        .is_some_and(|(_, date)| valid_date(date) && date <= today)
}

/// Order dated facts oldest first and identify stale lines by their file index.
/// Display has no loss cap. Only the writer restricts this to editable lines.
pub(super) fn stale_facts(all: &mut [Fact<'_>], today: &str) -> BTreeMap<usize, &'static str> {
    all.sort_by_key(|f| (f.date, f.index));
    let mut seen = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut stale = BTreeMap::new();
    for fact in all.iter().rev() {
        // Remember the newest value even after it expires. An older, superseded
        // value must not become current again just because its successor expired.
        let superseded = fact_key(&fact.text).is_some_and(|key| !keys.insert(key));
        let why = if expired(&fact.text, today) {
            "Expired"
        } else if !seen.insert(&fact.text) {
            "Duplicate"
        } else if superseded {
            "Superseded"
        } else {
            continue;
        };
        stale.insert(fact.index, why);
    }
    stale
}

fn curate(memory: &str, stamp: &str, today: &str, budget: usize) -> Option<TidyPlan> {
    let mut all = facts(memory);
    let editable = editable_lines(memory, &all);
    let cap = loss_cap(all.len()).min(TIDY_CHANGES_MAX);
    all.retain(|f| editable.contains(&f.index));
    let mut gone = BTreeSet::new();
    let mut archived = Vec::new();
    let mut notes = Vec::new();
    let mut remaining = memory.lines().count();
    let mut bytes = memory.len();
    // Remove older values before expiring their successors if the loss cap splits a group.
    let stale = stale_facts(&mut all, today);
    let candidates = all
        .iter()
        .filter_map(|f| stale.get(&f.index).map(|&why| (f, why)));
    // First recover space from known stale entries, then displace the oldest.
    for (fact, reason) in candidates.chain(all.iter().map(|f| (f, "Overflow"))) {
        if gone.len() == cap || (reason == "Overflow" && remaining <= budget && bytes <= FILE_MAX) {
            break;
        }
        if !gone.insert(fact.index) {
            continue;
        }
        archived.push(format!("{} · archived {today}", fact.raw));
        notes.push(format!("{reason}: {}", fact.raw));
        remaining -= 1;
        bytes = bytes.saturating_sub(fact.raw.len() + 1);
    }
    (!gone.is_empty()).then(|| tidy_removals(memory, &gone, archived, notes, stamp))
}

impl AgentControl {
    pub(crate) fn memory_tool(&self, caller: &ControlTab, action: MemoryAction) -> R<String> {
        let Ok(_lifecycle) = self.bot_moves.try_read() else {
            return fail("Bot folders are being updated. Try again.");
        };
        let folder = Path::new(&caller.cwd);
        if caller.device.is_some() || !folder.is_absolute() || !real_bot_folder(folder) {
            return fail("Memory requires a local session folder.");
        }
        let bot = self.bot_of_folder(&caller.cwd);
        let _queue = self.memory_queue.relock();
        if matches!(action, MemoryAction::Read) {
            let memory = read_text(folder, MEMORY_FILE)?.unwrap_or_default();
            let lines = memory.lines().map(String::from).collect::<Vec<_>>();
            return Ok(crate::redact::secret_lines(&lines).join("\n"));
        }
        self.edit_memory(folder, bot.as_ref(), caller.session_path.clone(), action)
            .map(|result| result.to_string())
    }

    pub(in crate::agentctl::service::work) fn learning_memory(
        &self,
        bot: &BotRecord,
        tidy: bool,
    ) -> R<Value> {
        let _queue = self.memory_queue.relock();
        let folder = Path::new(&bot.folder);
        let archived = if tidy {
            self.edit_memory(folder, Some(bot), None, MemoryAction::Curate)?["archived"].clone()
        } else {
            Value::Null
        };
        let memory = read_text(folder, MEMORY_FILE)?.unwrap_or_default();
        let lines = memory.lines().map(String::from).collect::<Vec<_>>();
        let masked = crate::redact::secret_lines(&lines);
        let mut all = facts(&memory);
        all.sort_by_key(|fact| (fact.date, fact.index));
        let recent: Vec<_> = all
            .iter()
            .rev()
            .filter(|fact| fact.date.is_some() && masked[fact.index] == lines[fact.index])
            .take(3)
            .map(|fact| json!({"date":fact.date,"text":super::super::one_line(&fact.text,160)}))
            .collect();
        Ok(
            json!({"count":all.len(), "lines":lines.len(), "lineBudget":crate::sidecar::memory_line_budget(),
            "archived":archived, "recent":recent,"recall":self.mem().bot_recall.get(&bot.id)}),
        )
    }

    fn edit_memory(
        &self,
        folder: &Path,
        bot: Option<&BotRecord>,
        session: Option<String>,
        action: MemoryAction,
    ) -> R<Value> {
        let now = self.now();
        let date = crate::clock::iso(now as u64);
        let today = &date[..10];
        let budget = crate::sidecar::memory_line_budget();
        for _ in 0..ATTEMPTS {
            let read = read_text(folder, MEMORY_FILE)?;
            let memory = read.as_deref().unwrap_or_default();
            let edited = edit(memory, &action, today)?;
            let change = memory_change(
                memory,
                &edited,
                MemoryAuthor {
                    kind: "chat".into(),
                    session: session.clone(),
                    ..Default::default()
                },
            );
            if let Some(bot) = bot
                && !change.added.is_empty()
                && !keep_out(&change.added, &self.recently_tidied(bot, now), "").is_empty()
            {
                return fail("That fact was recently archived. Your owner can restore it.");
            }
            let plan = curate(&edited, &tidy_stamp(now), today, budget);
            let after = plan.as_ref().map_or(edited.as_str(), |p| &p.after);
            if !change.added.is_empty()
                && (after.lines().count() > budget
                    || change
                        .added
                        .iter()
                        .any(|added| !after.lines().any(|l| l == added)))
            {
                return fail(
                    "Cannot retain the new fact. Check expiry and curate MEMORY.md first.",
                );
            }
            if let Some(plan) = &plan {
                for (rel, lines) in &plan.files {
                    file_lines(folder, rel, "Archive", lines)?;
                }
            }
            if memory != after {
                if !replace_text(folder, MEMORY_FILE, read.as_deref(), after)? {
                    continue;
                }
                if let Some(bot) = bot {
                    if !change.is_empty() {
                        self.memory_note(bot, &change);
                    }
                    if let Some(plan) = &plan {
                        self.memory_note(bot, &plan.change);
                    }
                    self.mem()
                        .memory_known
                        .insert(bot.id.clone(), after.to_owned());
                }
            }
            let mut result = json!({"changed":memory != after,"lines":after.lines().count(),
                "lineBudget":budget,"archived":plan.as_ref().map_or(0, |p|p.change.removed.len())});
            if let MemoryAction::Add { text } = &action {
                add_related_hint(&mut result, after, text, &change.added);
            }
            return Ok(result);
        }
        fail("MEMORY.md changed while editing. Read it again.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_key_does_not_revive_its_previous_value_when_the_cap_splits_a_group() {
        let input =
            "- 2026-01-01 Fact(host): old\n- 2026-02-01 Fact(host): new [expires=2026-03-01]\n";
        let first = curate(input, "one", "2026-04-01", 200).unwrap();
        assert!(!first.after.contains("old"));
        let second = curate(&first.after, "two", "2026-04-01", 200).unwrap();
        assert!(second.after.trim().is_empty());
    }

    #[test]
    fn auto_curator_expires_supersedes_and_archives_oldest_overflow_with_a_loss_cap() {
        let input = "# Memory\n- 2026-01-01 Rule: always verify\n- 2026-01-01 Fact(runtime): A\n- 2026-02-02 Fact(runtime): B\n- 2026-01-01 demo [expires=2026-02-01]\n- 2026-01-02 oldest\n- 2026-02-02 active\n- 2026-03-01 example\n- 2026-05-01 final\n";
        let plan = curate(input, "stamp", "2026-06-01", 6).unwrap();
        assert_eq!(plan.change.removed.len(), 2);
        assert!(!plan.after.contains("demo") && !plan.after.contains("runtime): A"));
        let next = curate(&plan.after, "stamp", "2026-06-01", 6).unwrap();
        assert_eq!(next.after.lines().count(), 6);
        assert!(next.after.contains("Rule: always verify") && next.after.contains("runtime): B"));
        assert!(!next.after.contains("oldest"));
        assert!(curate(&next.after, "stamp", "2026-06-01", 6).is_none());
    }
}
