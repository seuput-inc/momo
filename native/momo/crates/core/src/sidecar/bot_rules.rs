//! A bot chat on a backend other than omp. omp's bridge adds the `<momo-bot>` section to the system prompt of every
//! turn it builds (`resources/gui-bridge/modes/bots.ts`); on another backend the lane hands it to the backend's own
//! instruction channel each turn (`TurnInput.system_prompt`), never to the user's message, so the owner's words stay
//! theirs and the provider's stored conversation never holds the rules as a user message. What each backend takes
//! (checked on this Mac, 1 Dec 2026, with short real calls where a call was needed):
//! - a direct API (Anthropic, OpenAI, Google, OpenRouter, OpenAI-compatible): the request's own `system` /
//!   instructions field, built for every request, so a change reaches the next turn;
//! - Claude Code: `--append-system-prompt-file` of the turn's invocation (never the text on the command line, which
//!   a Windows `claude.cmd` shim cut at its first line break), which Claude keeps from a conversation's first turn
//!   only: a `--resume`d (or `--fork-session`ed) conversation answered from its first instructions when a later call
//!   appended others, so a change takes effect in the chat's next conversation;
//! - Codex CLI (`codex exec`, 0.172): `-c developer_instructions=…` of the turn's invocation, which Codex keeps in
//!   the thread as a developer message, never a user one; like Claude Code, an `exec resume`d thread answered from
//!   its first instructions when a later call gave others. Its `app-server` transport (Ask), whose thread opens with
//!   the session before any turn, refuses a turn that brings instructions;
//! - Antigravity (`agy --help` lists no system-prompt flag) and a generic PTY: no channel apart from the message, so a
//!   bot chat there is refused.
//!
//! The words are `resources/gui-bridge/modes/bot-section.json`, which the bridge renders too (byte-equal). After
//! Orca's bot session instructions (stablyai/orca `d75eb51c`, MIT: `src/main/bots/bot-session-instructions.ts`), which
//! give a launch its instructions apart from the user's turn.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::agent::types::HistoryMessage;
use crate::agent::{BackendId, ProviderCliKind};

const SECTION_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/modes/bot-section.json");
const SOUL_FILE: &str = "SOUL.md";
/// The largest SOUL.md read (the Bots page's own limit, `bot_files.rs`).
const SOUL_BYTES_MAX: u64 = 200_000;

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

    /// `SOUL.md` in the bot's folder as it is now: a regular file in the folder itself, never one a link points at
    /// (what is outside the bot's folder never reaches the provider); None when missing, a link or unreadable.
    pub fn soul(&self) -> Option<String> {
        let path = Path::new(&self.folder).join(SOUL_FILE);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file() || meta.len() > SOUL_BYTES_MAX {
            return None;
        }
        std::fs::read_to_string(path).ok()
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

/// Whether `backend` takes standing instructions per turn apart from the user's message.
pub(super) fn takes_instructions(backend: BackendId) -> bool {
    match backend {
        BackendId::Omp
        | BackendId::DirectApi(_)
        | BackendId::ProviderCli(ProviderCliKind::ClaudeCode | ProviderCliKind::Codex) => true,
        BackendId::ProviderCli(ProviderCliKind::Antigravity | ProviderCliKind::GenericPty) => false,
    }
}

/// Why a bot chat does not run on `backend`.
pub(super) fn refusal(backend: &str) -> String {
    format!(
        "A bot's chat cannot run on {backend}: it takes no standing instructions apart from your message. Switch this chat to omp, Claude Code, Codex CLI or a direct API."
    )
}

/// The instructions a turn of this chat gets through its backend's instruction channel: the section and what this
/// backend lacks.
pub(super) fn instructions(bot: &BotRules, backend: &str) -> String {
    let words = section_text();
    format!(
        "{}\n{}",
        section(bot, bot.soul().as_deref()),
        fill(&words.other_backend, &[("backend", backend)])
    )
}

/// A message the owner typed, as opposed to another session's message, a mail or a wake-up (the bridge's
/// `ownerPrompt`; the markers are the core's own, `service/wrap.rs`).
fn owner_typed(text: &str) -> bool {
    let start = text.trim_start();
    !text.trim().is_empty()
        && !start.starts_with("<momo-")
        && !text.contains("[momo dispatch ")
        && !text.contains("[momo request ")
}

/// The owner's own typed words of a message: quoted lines and pasted blocks left out (Orca's `ownerTypedSegments`).
pub(super) fn typed_words(text: &str) -> String {
    let mut kept = String::new();
    let mut rest = text;
    while let Some(open) = rest.find("<pasted_content") {
        kept.push_str(&rest[..open]);
        kept.push('\u{2063}');
        match rest[open..].find("</pasted_content") {
            Some(close) => {
                let tail = &rest[open + close..];
                rest = tail.find('>').map_or("", |end| &tail[end + 1..]);
            }
            None => rest = "",
        }
    }
    kept.push_str(rest);
    kept.lines()
        .filter(|line| !line.trim_start().starts_with('>'))
        .flat_map(|line| line.split('\u{2063}'))
        .map(|segment| segment.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What a bot chat on this lane says of itself (the bridge's `BotChatFacts`): the owner's turns, whether a turn runs,
/// and what started the last answered turn.
pub(super) fn chat_facts(history: &[HistoryMessage], streaming: bool) -> serde_json::Value {
    let owner_turns = history
        .iter()
        .filter(|message| message.role == "user" && owner_typed(&message.content))
        .count();
    let mut starter: Option<serde_json::Value> = None;
    let mut answered: Option<serde_json::Value> = None;
    for message in history {
        if message.role == "user" {
            starter = Some(if owner_typed(&message.content) {
                serde_json::json!({ "owner": true, "text": typed_words(&message.content) })
            } else {
                let from = message
                    .content
                    .split_once("from=\"")
                    .and_then(|(_, rest)| rest.split_once('"'))
                    .map(|(from, _)| from.to_owned())
                    .filter(|from| !from.is_empty())
                    .unwrap_or_else(|| "Momo".to_owned());
                serde_json::json!({ "owner": false, "text": "", "from": from })
            });
        } else if message.role == "assistant" && starter.is_some() {
            answered = starter.clone();
        }
    }
    let mut facts = serde_json::json!({ "ownerTurns": owner_turns, "streaming": streaming });
    if let Some(turn) = answered {
        facts["lastTurn"] = turn;
    }
    facts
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
    fn a_context_without_a_bot_names_none_and_the_instructions_name_what_the_backend_lacks() {
        assert!(
            BotRules::parse(&json!({ "bot": { "id": "b", "name": " ", "folder": "/x" } }))
                .is_none()
        );
        assert!(BotRules::parse(&json!({ "items": [] })).is_none());
        let text = instructions(&ada("/x/ada", false), "Claude Code");
        assert!(text.starts_with("<momo-bot>"), "{text}");
        assert!(text.contains("This chat runs on Claude Code"), "{text}");
        assert!(takes_instructions(BackendId::ProviderCli(
            ProviderCliKind::ClaudeCode
        )));
        assert!(takes_instructions(BackendId::ProviderCli(
            ProviderCliKind::Codex
        )));
        assert!(!takes_instructions(BackendId::ProviderCli(
            ProviderCliKind::Antigravity
        )));
        assert_eq!(js_slice("a😀b", 2), "a");
        assert_eq!(
            fill(
                "{name} in {folder}",
                &[("name", "{folder}"), ("folder", "/f")]
            ),
            "{folder} in /f"
        );
    }

    #[test]
    fn a_soul_behind_a_link_never_reaches_the_provider() {
        let dir = crate::fs::disk::make_temp_dir("momo-bot-soul-").unwrap();
        let outside = dir.join("outside.md");
        std::fs::write(&outside, "secret plans").unwrap();
        let folder = dir.join("ada");
        std::fs::create_dir(&folder).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, folder.join("SOUL.md")).unwrap();
        let bot = ada(&folder.to_string_lossy(), false);
        #[cfg(unix)]
        assert_eq!(bot.soul(), None);
        std::fs::remove_file(folder.join("SOUL.md")).ok();
        std::fs::write(folder.join("SOUL.md"), "I build.").unwrap();
        assert_eq!(bot.soul().as_deref(), Some("I build."));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_chat_says_its_owners_turns_and_who_started_its_last_turn_with_quotes_and_pastes_cut() {
        let said = |role: &str, content: &str| HistoryMessage {
            role: role.into(),
            content: content.into(),
        };
        let facts = chat_facts(
            &[
                said("user", "hi"),
                said("assistant", "hey"),
                said(
                    "user",
                    "<momo-agent-message from=\"Planner\">\nnote it\n</momo-agent-message>",
                ),
                said("assistant", "noted"),
            ],
            false,
        );
        assert_eq!(facts["ownerTurns"], 1);
        assert_eq!(
            facts["lastTurn"],
            json!({ "owner": false, "text": "", "from": "Planner" })
        );
        let facts = chat_facts(
            &[
                said(
                    "user",
                    "> staging endpoint retired\nkeep <pasted_content id=1>old notes</pasted_content> this",
                ),
                said("assistant", "ok"),
            ],
            true,
        );
        assert_eq!(facts["streaming"], true);
        assert_eq!(facts["lastTurn"]["text"], "keep\nthis");
    }
}
