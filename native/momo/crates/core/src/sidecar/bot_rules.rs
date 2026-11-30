//! A bot chat on a backend other than omp (Claude Code, Codex, a direct API). omp's bridge adds the `<momo-bot>`
//! section to every prompt it builds (`resources/gui-bridge/modes/bots.ts`); these backends keep the instructions a
//! conversation started with, and a resumed one keeps them across the app's restarts. So the lane puts the section in
//! front of the next message whenever the conversation may not hold this version of it, and records the version on
//! the conversation's resume handle (`metadata.momoRules`) once the provider took that turn: a resumed conversation
//! is not told again, while a fresh, forked or switched one (no handle, or another one) is.
//!
//! After Orca's bot session instructions and rules updates (stablyai/orca `d75eb51c`, MIT:
//! `src/main/bots/bot-session-instructions.ts`, `src/main/bots/bot-turn-rules-update.ts`), re-implemented: the
//! receipt is the key of what was sent, only a turn the provider started moves it, so a lost one sends again.
//! The words are `resources/gui-bridge/modes/bot-section.json`, which the bridge renders too.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::agent::ResumeHandle;

const SECTION_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/modes/bot-section.json");
/// Where a resume handle keeps the key of the section its conversation holds.
pub(super) const RULES_KEY: &str = "momoRules";
/// Bumped when a stored key stops vouching for what a conversation holds.
const KEY_VERSION: &str = "v1";
const SOUL_FILE: &str = "SOUL.md";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Section {
    intro: String,
    rules: Vec<String>,
    soul: String,
    no_soul: String,
    soul_max: usize,
    first_run: Vec<String>,
    other_backend: String,
    update: String,
}

fn section_text() -> &'static Section {
    static SECTION: std::sync::OnceLock<Section> = std::sync::OnceLock::new();
    SECTION.get_or_init(|| serde_json::from_str(SECTION_JSON).expect("bot-section.json"))
}

/// The bot a chat belongs to, as the core's bot pass hands it (`agent_control_bot`'s `BotContext`).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BotRules {
    pub name: String,
    pub folder: String,
    pub first_run: bool,
}

impl BotRules {
    /// The bot of a `BotContext`; None when it names no bot (the bridge's `parseBotContext` refuses the same).
    pub fn parse(context: &Value) -> Option<BotRules> {
        let bot = context.get("bot")?;
        let line = |key: &str| {
            bot.get(key)
                .and_then(Value::as_str)
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty())
        };
        let (_, name) = (line("id")?, line("name")?);
        let folder = bot
            .get("folder")
            .and_then(Value::as_str)
            .filter(|folder| !folder.is_empty())?
            .to_owned();
        Some(BotRules {
            name,
            folder,
            first_run: bot.get("firstRun").and_then(Value::as_bool) == Some(true),
        })
    }

    /// `SOUL.md` in the bot's folder as it is now; None when missing or unreadable.
    pub fn soul(&self) -> Option<String> {
        std::fs::read_to_string(Path::new(&self.folder).join(SOUL_FILE)).ok()
    }
}

/// Fills `{name}`-style holes in one pass (the bridge's `fillSection`).
fn fill(text: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let hole = after.find('}').map(|close| &after[..close]);
        match hole.and_then(|key| values.iter().find(|(name, _)| *name == key)) {
            Some((key, value)) => {
                out.push_str(value);
                rest = &after[key.len() + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The first `units` UTF-16 code units of `text`, as JavaScript's `slice(0, units)` keeps them (a surrogate pair cut
/// in half keeps neither half).
fn js_slice(text: &str, units: usize) -> &str {
    let mut seen = 0;
    for (at, ch) in text.char_indices() {
        seen += ch.len_utf16();
        if seen > units {
            return &text[..at];
        }
    }
    text
}

/// The `<momo-bot>` section, as the bridge's `botSection` renders it.
pub(super) fn section(bot: &BotRules, soul: Option<&str>) -> String {
    let words = section_text();
    let who = match soul.map(str::trim).filter(|soul| !soul.is_empty()) {
        Some(soul) => fill(&words.soul, &[("soul", js_slice(soul, words.soul_max))]),
        None => words.no_soul.clone(),
    };
    let mut lines = vec![
        "<momo-bot>".to_owned(),
        fill(
            &words.intro,
            &[("name", &bot.name), ("folder", &bot.folder)],
        ),
    ];
    lines.extend(words.rules.iter().cloned());
    lines.push(if bot.first_run {
        format!("{who}\n{}", words.first_run.join("\n"))
    } else {
        who
    });
    lines.push("</momo-bot>".to_owned());
    lines.join("\n")
}

/// What goes in front of a message to a conversation that may not hold this version: the update line, the section
/// and what this backend lacks; and its key.
pub(super) fn update(bot: &BotRules, soul: Option<&str>, backend: &str) -> (String, String) {
    let words = section_text();
    let text = format!(
        "{}\n\n{}\n{}",
        words.update,
        section(bot, soul),
        fill(&words.other_backend, &[("backend", backend)])
    );
    let digest = Sha256::digest(format!("{KEY_VERSION}\n{text}").as_bytes());
    let key = digest
        .iter()
        .take(12)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    (key, text)
}

/// The key `handle`'s conversation holds.
pub(super) fn held(handle: Option<&ResumeHandle>) -> Option<&str> {
    handle?.metadata.get(RULES_KEY).map(String::as_str)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn ada(folder: &str, first_run: bool) -> BotRules {
        BotRules::parse(&json!({
            "bot": { "id": "b1", "name": "Ada", "folder": folder, "paused": false, "firstRun": first_run },
            "items": [], "needsYou": [], "live": [],
        }))
        .unwrap()
    }

    /// Rendered by the bridge's `botSection` (bots-core.ts) for the same bots; the two renderers share
    /// bot-section.json, and this holds the Rust one to the TypeScript's output byte for byte.
    #[test]
    fn the_section_is_the_bridges_text() {
        let cases: Value = serde_json::from_str(include_str!("bot_rules_cases.json")).unwrap();
        let soul = "  # Ada\n\nI build.\n".to_owned();
        let named = BotRules {
            name: "Ada {folder}".into(),
            folder: "/x/ada".into(),
            first_run: false,
        };
        assert_eq!(section(&named, Some(&soul)), cases["withSoul"]);
        assert_eq!(section(&ada("/x/ada", true), None), cases["noSoul"]);
        let long = "x".repeat(9000);
        assert_eq!(
            section(&ada("/x/ada", true), Some(&long)),
            cases["firstSoul"]
        );
    }

    #[test]
    fn a_context_without_a_bot_names_none_and_the_key_follows_the_words() {
        assert!(
            BotRules::parse(&json!({ "bot": { "id": "b", "name": " " , "folder": "/x" } }))
                .is_none()
        );
        assert!(BotRules::parse(&json!({ "items": [] })).is_none());
        let bot = ada("/x/ada", false);
        let (key, text) = update(&bot, Some("I build."), "Claude Code");
        assert!(text.starts_with("[Momo rules update:"), "{text}");
        assert!(text.contains("This chat runs on Claude Code"), "{text}");
        assert_eq!(update(&bot, Some("I build."), "Claude Code").0, key);
        assert_ne!(update(&bot, Some("I build more."), "Claude Code").0, key);
        assert_ne!(
            update(&ada("/x/ada", true), Some("I build."), "Claude Code").0,
            key
        );
        assert_eq!(js_slice("a😀b", 2), "a");
        assert_eq!(
            fill(
                "{name} in {folder}",
                &[("name", "{folder}"), ("folder", "/f")]
            ),
            "{folder} in /f"
        );
    }
}
