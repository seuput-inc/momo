//! Compile Momo's structured context before transport. Only the assembler
//! supplies byte offsets. No user text, markup or memory can declare a boundary.
use super::TurnInput;
use serde::Deserialize;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

tokio::task_local! {
    static REFERENCE: TurnReference;
}

/// A private reference belongs only to the outgoing user message. Keep it
/// outside TurnInput, journal records, handoffs and the instruction cache.
/// Adapters moving a request to a separate task capture this handle and
/// recheck access every time they construct a fresh wire projection.
#[derive(Clone, Default)]
pub struct TurnReference(Option<Arc<dyn Fn() -> Option<String> + Send + Sync>>);

impl TurnReference {
    pub fn new(render: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(render)))
    }

    pub async fn scope<F: Future>(self, send: F) -> F::Output {
        REFERENCE.scope(self, send).await
    }

    /// Inspect the same deferred, permission-checked text the adapters append.
    #[cfg(feature = "test-support")]
    pub fn test_current_text() -> String {
        let mut text = String::new();
        Self::current().append(&mut text);
        text
    }

    pub(super) fn current() -> Self {
        REFERENCE.try_with(Clone::clone).unwrap_or_default()
    }

    pub(super) fn pending(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn append(&self, prompt: &mut String) {
        if let Some(data) = self.0.as_ref().and_then(|render| render()) {
            prompt.push_str(&data);
        }
    }
}

/// UTF-8 bytes, including labels and truncation markers. The OMP bridge uses
/// the same table. Keep mandatory instructions and access rules outside it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budgets {
    pub items: usize,
    pub needs_you: usize,
    pub live: usize,
    pub host: usize,
    pub active_goals: usize,
    pub recent_events: usize,
    pub memory: usize,
    pub roster_reference: String,
    pub truncated: String,
}

pub static BUDGETS: LazyLock<Budgets> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../../../../resources/gui-bridge/modes/context-compiler.json"
    ))
    .expect("context-compiler.json")
});

/// Reserve the marker before cutting, never split a Unicode scalar.
pub fn bounded(mut text: String, bytes: usize) -> String {
    if text.len() > bytes {
        let marker = &BUDGETS.truncated;
        if bytes < marker.len() {
            return String::new();
        }
        text.truncate(text.floor_char_boundary(bytes - marker.len()));
        text.push_str(marker);
    }
    text
}

impl TurnInput {
    /// Replace only the verified, assembler-provided UTF-8 range. Keep the
    /// original available if this turn itself has to start a new context.
    pub fn abbreviate_roster(&mut self, range: Range<usize>) {
        let body = self.prompt[range.clone()].to_owned();
        self.room_roster = Some(Box::new((range.start, body)));
        self.prompt.replace_range(range, &BUDGETS.roster_reference);
    }

    /// Assemble last, after any skill marker. With no changes the suffix
    /// may be empty, but a new conversation still needs the whole board.
    pub fn set_bot_work(&mut self, start: usize, live: String, full: String) {
        self.prompt.truncate(start);
        self.prompt.push_str(&live);
        self.bot_work = Some(Box::new((live, full)));
    }

    /// Leave room for the full wake when fitting other mail before it.
    pub fn full_prompt_len(&self) -> usize {
        self.prompt.len()
            + self
                .bot_work
                .as_deref()
                .map_or(0, |(live, full)| full.len().saturating_sub(live.len()))
            + self.room_roster.as_deref().map_or(0, |(_, body)| {
                body.len().saturating_sub(BUDGETS.roster_reference.len())
            })
    }

    pub fn prepend_mail(&mut self, prefix: &str) {
        self.prompt.insert_str(0, prefix);
        if let Some((start, _)) = self.room_roster.as_deref_mut() {
            *start += prefix.len();
        }
    }

    pub(super) fn prompt_after_compaction(&self) -> Cow<'_, str> {
        let mut text = Cow::Borrowed(self.prompt.as_str());
        if let Some((live, full)) = self.bot_work.as_deref() {
            // Restore the suffix before expanding a roster earlier in the
            // same prompt. Never search the owner's text for a marker.
            let prefix = self.prompt.strip_suffix(live).unwrap_or(&self.prompt);
            text = Cow::Owned(format!("{prefix}{full}"));
        }
        let Some((start, body)) = self.room_roster.as_deref() else {
            return text;
        };
        let mut text = text.into_owned();
        if let Some(end) = start.checked_add(BUDGETS.roster_reference.len())
            && text.get(*start..end) == Some(&BUDGETS.roster_reference)
        {
            text.replace_range(*start..end, body);
        } else {
            // Preserve the whole message if a transport changed its framing.
            text.push_str("\n\n");
            text.push_str(body);
        }
        Cow::Owned(text)
    }
}

/// Compile the inspector's sections in order, with one independently
/// replaceable tail. The boundary belongs to this bot, including its SOUL.
pub fn standing<'a>(
    prompt: String,
    sections: impl Iterator<Item = &'a str>,
    stable_count: usize,
) -> TurnInput {
    let mut input = TurnInput::text(prompt);
    for (i, text) in sections.enumerate() {
        let system = input.system_prompt.get_or_insert_default();
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        if i == stable_count {
            input.memory_start = Some(system.len());
        }
        system.push_str(text);
    }
    input
}

/// Routing finishes after the lane has read memory. Put the reusable
/// inventory before the live tail even on transports that send the raw text.
pub fn route(input: &mut TurnInput, index: &str, guidance: &str) {
    if !index.is_empty() {
        let system = input.system_prompt.get_or_insert_default();
        if let Some(start) = &mut input.memory_start {
            system.insert_str(*start, &format!("{index}\n\n"));
            input.capabilities_start = Some(*start);
            *start += index.len() + 2;
        } else {
            system.push_str("\n\n");
            input.capabilities_start = Some(system.len());
            system.push_str(index);
        }
    }
    append_turn_context(input, guidance);
}

/// Skill guidance and recovery share a single per-turn tail. Moving this
/// boundary on a second append would promote the first note into the cache.
pub fn append_turn_context(input: &mut TurnInput, note: &str) {
    if note.is_empty() {
        return;
    }
    let system = input.system_prompt.get_or_insert_default();
    system.push_str("\n\n");
    input.turn_context_start.get_or_insert(system.len());
    system.push_str(note);
}

#[derive(Clone, Default)]
pub(super) struct Sections {
    pub(super) rules: Option<String>,
    pub(super) memory: Option<String>,
    pub(super) index: Option<String>,
}

impl Sections {
    pub(super) fn digest(&self) -> String {
        // Encode the section boundaries too. Per-turn warnings never enter this digest.
        crate::sha256_hex(
            &serde_json::to_vec(&(&self.rules, &self.memory, &self.index)).expect("strings"),
        )
    }

    pub(super) fn split<'a>(mut text: &'a str, input: &TurnInput) -> (Self, Option<&'a str>) {
        // Offsets come only from local assembly. Strip just the separator we inserted.
        let mut take = |offset: Option<usize>| {
            let (prefix, part) = text.split_at_checked(offset?)?;
            text = if prefix.is_empty() {
                ""
            } else {
                prefix.strip_suffix("\n\n")?
            };
            Some(part)
        };
        let once = take(input.turn_context_start);
        // Accept both already-compiled turns and callers that append
        // inventory after memory. Consume the last section first.
        let (memory, index) = if input.memory_start > input.capabilities_start {
            (take(input.memory_start), take(input.capabilities_start))
        } else {
            let index = take(input.capabilities_start);
            (take(input.memory_start), index)
        };
        (
            Self {
                rules: Some(text.to_owned()),
                memory: memory.map(str::to_owned),
                index: index.map(str::to_owned),
            },
            once,
        )
    }
}

/// Direct API resends the entire system field on every request. Keep the
/// capability index with the rules, before mutable memory and turn guidance.
/// Return the byte boundary for providers with explicit cache breakpoints.
pub fn direct_system(input: &TurnInput) -> Option<(String, usize)> {
    let Some(text) = input.system_prompt.as_deref() else {
        // A snapshot by itself has no cacheable bytes.
        return input.prior_memory.clone().map(|note| (note, 0));
    };
    if !matches!((input.memory_start, input.capabilities_start), (Some(m), Some(i)) if m < i) {
        // The lane already compiled this turn. Avoid copying and rejoining
        // each section and preserve a tail at byte zero (no standing rules).
        let end = input
            .memory_start
            .or(input.turn_context_start)
            .map_or(text.len(), |start| {
                text.get(..start)
                    .and_then(|prefix| prefix.strip_suffix("\n\n"))
                    .map_or(0, str::len)
            });
        // Match the inspector: live MCP instructions, the current snapshot,
        // then skill guidance and recovery. Keep them all outside the cache boundary.
        let system = match input.prior_memory.as_deref() {
            Some(memory) => match input
                .turn_context_start
                .and_then(|start| text.split_at_checked(start))
            {
                Some((head, tail)) => format!("{head}{memory}\n\n{tail}"),
                None => format!("{text}\n\n{memory}"),
            },
            None => text.to_owned(),
        };
        return Some((system, end));
    }
    let (parts, once) = Sections::split(text, input);
    let mut system = parts.rules.unwrap_or_default();
    if let Some(index) = parts.index {
        system.push_str("\n\n");
        system.push_str(&index);
    }
    let prefix = system.len();
    for dynamic in [parts.memory.as_deref(), input.prior_memory.as_deref(), once]
        .into_iter()
        .flatten()
    {
        system.push_str("\n\n");
        system.push_str(dynamic);
    }
    Some((system, prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_assembled_roster_is_restored_after_other_mail_is_prepended() {
        let owner = format!("질문 {}\n", BUDGETS.roster_reference);
        let roster = "Members:\n- 멤버";
        let full = format!("{owner}{roster}\nend");
        let mut input = TurnInput::text(&full);
        input.abbreviate_roster(owner.len()..owner.len() + roster.len());
        assert!(!serde_json::to_string(&input).unwrap().contains("멤버"));
        let prefix = "메일\n";
        input.prepend_mail(prefix);
        input.prompt.push_str("\nfooter");
        let restored = input.prompt_after_compaction();
        assert_eq!(restored, format!("{prefix}{full}\nfooter"));
        assert_eq!(input.full_prompt_len(), restored.len());
        assert_eq!(input.prompt.matches(&BUDGETS.roster_reference).count(), 2);

        input.room_roster.as_deref_mut().unwrap().0 = usize::MAX;
        assert_eq!(
            input.prompt_after_compaction(),
            format!("{}\n\n{roster}", input.prompt)
        );
    }

    #[test]
    fn only_local_work_suffixes_expand_even_when_the_board_was_unchanged() {
        for live in ["", "\n\nHost: RAM low."] {
            let owner = "질문\n\nHost: RAM low.";
            let full = "\n\nOpen items:\n- #1 확인 [working]\n\nHost: RAM low.";
            let mut input = TurnInput::text(owner);
            input.set_bot_work(owner.len(), live.to_owned(), full.to_owned());
            input.prepend_mail("메일\n");
            assert_eq!(input.prompt, format!("메일\n{owner}{live}"));
            let restored = input.prompt_after_compaction();
            assert_eq!(restored, format!("메일\n{owner}{full}"));
            assert_eq!(input.full_prompt_len(), restored.len());
            assert!(!serde_json::to_string(&input).unwrap().contains("확인"));
        }
    }

    #[test]
    fn direct_memory_uses_the_inspector_slot_before_guidance_and_recovery() {
        let note = "메모 🚀\n\nMCP servers\n\nwarning";
        let mut bare = TurnInput::text("go");
        assert_eq!(direct_system(&bare), None);
        bare.prior_memory = Some(note.into());
        assert_eq!(direct_system(&bare), Some((note.into(), 0)));
        for mcp in [None, Some("MCP servers")] {
            for index in ["", "inventory"] {
                for warning in ["", "warning"] {
                    let sections = ["rules 🔒"].into_iter().chain(mcp);
                    let mut live = standing("go".into(), sections.clone(), 1);
                    let mut inspector = standing("go".into(), sections.chain([note]), 1);
                    for turn in [&mut live, &mut inspector] {
                        route(turn, index, warning);
                        if !warning.is_empty() {
                            append_turn_context(turn, "goal");
                        }
                    }
                    live.prior_memory = Some(note.into());
                    assert_eq!(direct_system(&live), direct_system(&inspector));
                }
            }
        }

        // Older callers add the inventory after live context.
        let mut old = standing("go".into(), ["rules", "MCP servers"].into_iter(), 1);
        let raw = old.system_prompt.as_mut().unwrap();
        raw.push_str("\n\n");
        old.capabilities_start = Some(raw.len());
        raw.push_str("inventory");
        append_turn_context(&mut old, "warning");
        old.prior_memory = Some(note.into());
        let (system, end) = direct_system(&old).unwrap();
        assert_eq!(&system[..end], "rules\n\ninventory");
        assert_eq!(
            &system[end..],
            format!("\n\nMCP servers\n\n{note}\n\nwarning")
        );
    }

    #[test]
    fn recovery_keeps_the_cache_bytes_and_instruction_digest_after_routing() {
        for memory in [None, Some("memory")] {
            for guidance in ["", "skill warning"] {
                let mut input = standing("go".into(), ["rules 🎯"].into_iter().chain(memory), 1);
                route(&mut input, "inventory", guidance);
                let (before, end) = direct_system(&input).unwrap();
                let (stable, _) = Sections::split(&before, &input);
                append_turn_context(&mut input, "goal 🚀");
                let (after, boundary) = direct_system(&input).unwrap();
                let (current, tail) = Sections::split(&after, &input);
                assert_eq!(&before[..end], &after[..boundary]);
                assert_eq!(stable.digest(), current.digest());
                assert_eq!(tail.unwrap(), format!("{guidance}\n\ngoal 🚀").trim_start());
                assert_eq!(input.prompt, "go");
            }
        }
    }
}
