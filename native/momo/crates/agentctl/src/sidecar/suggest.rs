//! Prompt suggestions on a tab of another backend (Claude Code, Codex CLI, Antigravity, a direct API, on this computer
//! or a paired host's). omp's bridge makes them for an OMP tab (`resources/gui-bridge/modes/next-prompt-engine.ts`); a
//! tab on another backend runs no omp and no bridge, so its lane makes them here and speaks the bridge's commands and
//! frames (`next-prompt-contracts.ts`): `get_next_prompt`, `next_prompt_set`, `next_prompt_shown`,
//! `set_next_prompt_draft`, `refresh_next_prompt`, `cancel_next_prompt`, `set_next_prompt_children` and
//! `complete_inline` in, `next_prompt_config` and `next_prompt_update` out. The composer shows them as it shows an OMP
//! tab's: the best one as the placeholder (Tab/→ accepts), the rest as chips.
//!
//! One request per finished turn, made as a one-off session of the model the fast helper role names
//! (`OrchestrationConfig.fastHelper`), else of the tab's own account and model: in an empty folder of its own (no
//! project context file rides along), read-only, kept in no backend's history (`SessionSpec::ephemeral`), cut at
//! [`TIMEOUT`] and stopped the moment it is no longer wanted (a keystroke, a new turn, the tab closing, the switch off).
//! A failure is a quiet `unavailable` frame, never an error of the tab's own session.
//!
//! The rules are the bridge's in small (its `next-prompt-core.ts` runs in omp's process, which this lane does not
//! have): the same limits, the reply language of the user's own messages, never an excerpt of what the user typed,
//! a line in the assistant's voice or one restating the user's last message dropped.

#[path = "suggest_voice.rs"]
mod voice;

use crate::agent::types::HistoryMessage;
use crate::schedules::quiet_result;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;

/// How long one request may take, the backend's start included (a CLI starts in seconds).
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// At most this many candidates: the best (placeholder) plus the chips (`MAX_CANDIDATES`).
pub const MAX_CANDIDATES: usize = 3;
/// One candidate's limit in Korean, Chinese or Japanese (`MAX_CANDIDATE_CHARS_CJK`) and in other scripts
/// (`MAX_CANDIDATE_CHARS`); the request asks for [`ASKED_CANDIDATE_CHARS_CJK`], since the model overshoots a stated one.
pub const MAX_CANDIDATE_CHARS_CJK: usize = 48;
pub const MAX_CANDIDATE_CHARS: usize = 60;
pub const ASKED_CANDIDATE_CHARS_CJK: usize = 40;
/// The reply being followed up is clipped to this many characters, the older replies to [`OLDER_REPLY_CHARS`].
const LAST_REPLY_CHARS: usize = 1800;
const OLDER_REPLY_CHARS: usize = 700;
/// Replies of the assistant the request reads (the last one and those before it).
const REPLIES: usize = 3;
/// The user's typed messages the language and register are read from (`REGISTER_MESSAGES`).
const REGISTER_MESSAGES: usize = 6;

/// The prompt-suggestion state of one lane.
#[derive(Debug)]
pub(super) struct Suggest {
    /// Pref `nextPromptSuggestions` as main tells it (`next_prompt_set`); on until told otherwise.
    pub enabled: bool,
    /// A window, phone or paired device shows the tab (`next_prompt_shown`); a tab nobody shows asks nothing.
    pub shown: bool,
    /// The person has a draft in the composer (`set_next_prompt_draft {empty: false}`).
    pub drafting: bool,
    /// The latest clean turn and its context. Zero until a turn finishes cleanly.
    pub moment: u64,
    /// The moment the last request finished for (answered or failed). A running refresh leaves it intact.
    pub asked: Option<u64>,
    /// Bumped by every cancel: an answer of an older epoch is dropped.
    pub epoch: u64,
    /// The running request's cancel switch.
    pub running: Option<watch::Sender<bool>>,
    /// The session's last suggestion (`NextPromptLast`), empty once a turn starts.
    pub last: Option<Value>,
    /// The model the last request ran on (`NextPromptModelUsed`).
    pub model: Option<Value>,
    /// Why the last request failed (`NextPromptUnavailable`) and the provider's words.
    pub unavailable: Option<(&'static str, Option<String>)>,
    /// Requests made since the lane opened.
    pub requests: u64,
    /// The sessions the main agent opened that still run or wait (`set_next_prompt_children`).
    pub children: Vec<Child>,
    pub ids: u64,
}

impl Default for Suggest {
    fn default() -> Self {
        Self {
            enabled: true,
            shown: true,
            drafting: false,
            moment: 0,
            asked: None,
            epoch: 0,
            running: None,
            last: None,
            model: None,
            unavailable: None,
            requests: 0,
            children: Vec::new(),
            ids: 0,
        }
    }
}

/// A session the main agent opened (`NextPromptChild`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Child {
    pub title: String,
    pub waiting: bool,
}

impl Suggest {
    /// Stops the running request, if any; its answer is dropped.
    pub fn cancel(&mut self) -> bool {
        self.epoch += 1;
        match self.running.take() {
            Some(cancel) => {
                let _ = cancel.send(true);
                true
            }
            None => false,
        }
    }

    /// Whether an automatic request may start now (`gateSuggestion`); `forced` asks past an unchanged moment.
    pub fn may_ask(&self, forced: bool) -> bool {
        self.enabled
            && self.shown
            && !self.drafting
            && self.running.is_none()
            && self.moment > 0
            && (forced || self.asked != Some(self.moment))
    }

    pub fn next_id(&mut self, tab: &str, at: u64) -> String {
        self.ids += 1;
        format!("{tab}-{at}-{}", self.ids)
    }

    /// `NextPromptState` (`get_next_prompt`, and the `next_prompt_config` frame without `last`).
    pub fn state(&self, with_last: bool) -> Value {
        let mut state = json!({
            "suggestions": self.enabled,
            // No inline completion on another backend: the renderer makes no `complete_inline` request.
            "inline": false,
            "legacyExtension": false,
            "requests": { "suggest": self.requests, "inline": 0 },
        });
        if let Some(model) = &self.model {
            state["model"] = model.clone();
        }
        if let Some((reason, detail)) = &self.unavailable {
            state["unavailable"] = json!(reason);
            if let Some(detail) = detail {
                state["detail"] = json!(detail);
            }
        }
        if with_last && let Some(last) = &self.last {
            state["last"] = last.clone();
        }
        state
    }
}

/// `{suggestions, inline}` of `next_prompt_set`: anything not a boolean reads as on (`normalizeNextPrompt`).
pub(super) fn enabled_of(params: &Value) -> bool {
    params
        .get("suggestions")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// `set_next_prompt_children`'s list, at most `MAX_NEXT_PROMPT_CHILDREN`.
pub(super) fn children_of(params: &Value) -> Vec<Child> {
    params
        .get("children")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let title = item.get("title")?.as_str()?.trim();
                    (!title.is_empty()).then(|| Child {
                        title: clip(title, 200),
                        waiting: item.get("waiting").and_then(Value::as_bool) == Some(true),
                    })
                })
                .take(20)
                .collect()
        })
        .unwrap_or_default()
}

/// `text` cut to `max` characters.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

use voice::{Register, SentMessages, WorkInHand, hangul, request_parts};

/// Korean, Chinese or Japanese script: a word is one or two characters there.
fn cjk(c: char) -> bool {
    hangul(c)
        || matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}')
}

/// The user's own typed messages, newest last: what the history holds as `user` minus Momo's own blocks.
fn typed(history: &[HistoryMessage]) -> Vec<&str> {
    history
        .iter()
        .filter(|message| message.role == "user")
        .map(|message| message.content.trim())
        .filter(|text| {
            !text.is_empty()
                && !text.starts_with('<')
                && !text.starts_with('/')
                && !text.starts_with("[momo-mail:")
        })
        .collect()
}

/// Whether the user writes in Korean: most letters of their latest messages are Hangul.
pub(super) fn writes_korean(history: &[HistoryMessage]) -> bool {
    let typed = typed(history);
    let (mut korean, mut other) = (0usize, 0usize);
    for text in typed.iter().rev().take(REGISTER_MESSAGES) {
        for c in text.chars() {
            if hangul(c) {
                korean += 1;
            } else if c.is_alphabetic() {
                other += 1;
            }
        }
    }
    korean > 0 && korean * 2 >= other
}

/// The Korean register of the user's latest messages (`userRegister`): the majority over their latest
/// [`REGISTER_MESSAGES`] messages that end in one (each read on its first line, else its last); none on a tie.
fn register(history: &[HistoryMessage]) -> Option<Register> {
    let ends: Vec<&str> = typed(history)
        .into_iter()
        .rev()
        .filter_map(|text| {
            let first = text.lines().next().unwrap_or_default();
            let last = text.lines().last().unwrap_or_default();
            [first, last]
                .into_iter()
                .find(|line| voice::register_of(line).is_some())
        })
        .take(REGISTER_MESSAGES)
        .collect();
    voice::majority(ends)
}

/// The request for the moment `history` ends at, or none when there is no reply to follow up. It quotes the
/// assistant's replies only: an excerpt of the user's own words is re-asked as a new request by a small model.
pub(super) fn request(history: &[HistoryMessage], children: &[Child]) -> Option<String> {
    // Check the actual turn before selecting older context. Never fall back to an earlier reply.
    let last = history.last()?;
    if last.role != "assistant" || last.content.trim().is_empty() || quiet_result(&last.content) {
        return None;
    }
    let replies: Vec<&str> = history
        .iter()
        .rev()
        .filter(|message| message.role == "assistant")
        .map(|message| message.content.trim())
        .filter(|text| !text.is_empty() && !quiet_result(text))
        .take(REPLIES)
        .collect();
    let korean = writes_korean(history);
    let mut out = String::from(
        "You predict what the user will type next in a chat with a coding assistant. You do not answer, act or use \
         any tool; you only write the user's possible next messages.\n\n",
    );
    out.push_str("<user-style>\n");
    out.push_str(if korean {
        "language: Korean (write every line in Korean)\n"
    } else {
        "language: the language the user writes in (English when unsure)\n"
    });
    if korean {
        match register(history) {
            Some(Register::Polite) => {
                out.push_str("register: 존댓말 (polite, ending in 요 or 니다)\n")
            }
            Some(Register::Casual) => out.push_str("register: 반말 (casual, never 요 or 니다)\n"),
            None => {}
        }
    }
    out.push_str("</user-style>\n\n");
    if !children.is_empty() {
        out.push_str("<app-state>\n");
        for child in children.iter().take(8) {
            out.push_str(if child.waiting {
                "sessions-waiting-for-an-answer: "
            } else {
                "sessions-working-now: "
            });
            out.push_str(&child.title);
            out.push('\n');
        }
        out.push_str("</app-state>\n\n");
    }
    out.push_str("<assistant-replies oldest-first>\n");
    for (at, reply) in replies.iter().enumerate().rev() {
        let limit = if at == 0 {
            LAST_REPLY_CHARS
        } else {
            OLDER_REPLY_CHARS
        };
        out.push_str("<reply>\n");
        out.push_str(&clip(reply, limit));
        out.push_str("\n</reply>\n");
    }
    out.push_str("</assistant-replies>\n\n");
    let limit = if korean {
        format!("at most {ASKED_CANDIDATE_CHARS_CJK} characters")
    } else {
        "3 to 8 words".to_owned()
    };
    out.push_str(
        "First rule, above every other: a line is only a step nobody has asked for, started or finished yet. Never \
         write what the user already asked for (in any wording), what the assistant did, is doing, said it will do or \
         handed to another session (sessions-working-now), or anything its replies list as done or under way. Write \
         instead what is still untouched: checking the result, an edge case, a test, a PR or release step, another \
         area, or an answer to an open choice. When fewer new steps exist, write only those: a repeated step is worse \
         than a missing line.\n\n",
    );
    out.push_str(&format!(
        "Write exactly {MAX_CANDIDATES} different next messages the user would send to the assistant after the last \
         reply, one per line, best first. Each is in the user's own voice, addressed to the assistant, {limit}, a \
         concrete next step that follows from the last reply: never the assistant's words, never an offer or promise \
         of work, never a repeat of what the user already asked, nothing already done. If the last reply asks the \
         user to decide something, one line may answer it. Write only the {MAX_CANDIDATES} lines: no numbering, \
         quotes, labels or explanation."
    ));
    Some(out)
}

/// `ASKS_USER`'s endings: a question or a choice put to the user.
const ASKS_KO: [&str; 15] = [
    "할까요",
    "될까요",
    "좋을까요",
    "드릴까요",
    "볼까요",
    "갈까요",
    "할래요",
    "괜찮을까요",
    "원하세요",
    "어떠세요",
    "어떨까요",
    "정해 주세요",
    "정해주세요",
    "골라 주세요",
    "골라주세요",
];
/// `ASKS_USER`'s and `OFFERS_USER`'s English phrases.
const ASKS_EN: [&str; 13] = [
    "which one",
    "which option",
    "which do you",
    "do you want",
    "would you like",
    "would you prefer",
    "should i",
    "shall i",
    "let me know",
    "if you like",
    "if you want",
    "if you prefer",
    "want me to",
];
/// `OFFERS_USER`'s Korean phrases: a next step offered once the user says so.
const OFFERS_KO: [&str; 11] = [
    "원하시면",
    "필요하시면",
    "괜찮으시면",
    "말씀해 주",
    "말씀해주",
    "알려 주시면",
    "알려주시면",
    "정해 주시면",
    "정해주시면",
    "골라 주시면",
    "골라주시면",
];

/// A question, a choice or an offer put to the user in `text`.
fn asks_or_offers(text: &str) -> bool {
    let lower = text.to_lowercase();
    let trimmed = text.trim_end_matches(['.', '!', ' ']);
    text.contains(['?', '？'])
        || ASKS_KO.iter().any(|end| trimmed.ends_with(end))
        || OFFERS_KO.iter().any(|word| text.contains(word))
        || ASKS_EN.iter().any(|phrase| lower.contains(phrase))
}

/// `awaitsDecision` by its patterns, a little wider: the reply's last two paragraphs put a question or a choice to the
/// user or offer a next step. Wider only keeps more candidates.
fn awaits_decision(reply: &str) -> bool {
    let paragraphs: Vec<&str> = reply
        .split("\n\n")
        .filter(|part| !part.trim().is_empty())
        .collect();
    paragraphs
        .iter()
        .rev()
        .take(2)
        .any(|part| asks_or_offers(part))
}

/// `NOT_CLAIMED`'s Korean words: something not done, left, or only possible.
const NOT_CLAIMED_KO: [&str; 22] = [
    "아직",
    "않",
    "못",
    "없",
    "안 ",
    "남은",
    "남았",
    "남아",
    "전에",
    "대신",
    "수 있",
    "수있",
    "제안",
    "추천",
    "권장",
    "고려",
    "필요하",
    "다음 단계",
    "다음단계",
    "다음으로",
    "나중에",
    "할까",
];
/// `NOT_CLAIMED`'s English words.
const NOT_CLAIMED_EN: [&str; 20] = [
    "not",
    "no",
    "never",
    "yet",
    "pending",
    "todo",
    "remaining",
    "left",
    "before",
    "instead",
    "could",
    "can",
    "might",
    "may",
    "should",
    "would",
    "suggest",
    "recommend",
    "consider",
    "later",
];

/// A part of the reply that claims no work (`NOT_CLAIMED`): asking for it is a new request.
fn not_claimed(part: &str) -> bool {
    let lower = part.to_lowercase();
    asks_or_offers(part)
        || part.contains("원하")
        || NOT_CLAIMED_KO.iter().any(|word| part.contains(word))
        || lower.contains("n't")
        || lower.contains("next step")
        || lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|word| NOT_CLAIMED_EN.contains(&word))
}

/// `workInHandTexts` in small: what the latest reply says it did, is doing or will do (nothing while it waits for the
/// user's decision, whose listed options are theirs to pick) and the sessions the main agent opened.
pub(super) fn work_in_hand(history: &[HistoryMessage], children: &[Child]) -> Vec<String> {
    let mut work = Vec::new();
    let last = history
        .iter()
        .rev()
        .find(|message| !message.content.trim().is_empty());
    if let Some(reply) = last.filter(|message| message.role == "assistant") {
        let reply = reply.content.trim();
        if !awaits_decision(reply) {
            work.extend(
                request_parts(reply, true)
                    .into_iter()
                    .filter(|part| !not_claimed(part)),
            );
        }
    }
    work.extend(children.iter().map(|child| child.title.clone()));
    work
}

/// Windows-1252's byte for `c`, when it has one: what a UTF-8 text read as Windows-1252 shows.
fn cp1252(c: char) -> Option<u8> {
    const HIGH: [char; 27] = [
        '€', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', 'Ž', '‘', '’', '“', '”', '•',
        '–', '—', '˜', '™', 'š', '›', 'œ', 'ž', 'Ÿ',
    ];
    const BYTES: [u8; 27] = [
        0x80, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8C, 0x8E, 0x91, 0x92,
        0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0x9B, 0x9C, 0x9E, 0x9F,
    ];
    match u32::from(c) {
        0..=0x7F | 0xA0..=0xFF => u8::try_from(u32::from(c)).ok(),
        _ => HIGH.iter().position(|h| *h == c).map(|at| BYTES[at]),
    }
}

/// UTF-8 spelled in Windows-1252 characters ("ì•Œê² ì–´" for "알겠어", `isUtf8Mojibake`): two or more whole three- or
/// four-byte sequences, or two-byte ones led by Â/Ã. The model writes it now and then; it is refused, never repaired.
fn mojibake(text: &str) -> bool {
    let bytes: Vec<Option<u8>> = text.chars().map(cp1252).collect();
    let continuation = |at: usize| matches!(bytes.get(at), Some(Some(0x80..=0xBF)));
    let mut found = 0;
    let mut at = 0;
    while at < bytes.len() {
        let width = match bytes[at] {
            Some(0xC2 | 0xC3) => 2,
            Some(0xE0..=0xEF) => 3,
            Some(0xF0..=0xF4) => 4,
            _ => 0,
        };
        if width > 0 && (1..width).all(|step| continuation(at + step)) {
            found += 1;
            at += width;
        } else {
            at += 1;
        }
    }
    found >= 2
}

/// A line in the assistant's voice (`isAssistantVoice`, conservative).
fn assistant_voice(line: &str) -> bool {
    const KO: [&str; 9] = [
        "드릴게요",
        "드릴까요",
        "드리겠습니다",
        "둘게요",
        "두겠습니다",
        "원하시면",
        "알려 주시면",
        "보신다면",
        "하신다면",
    ];
    if KO.iter().any(|word| line.contains(word)) {
        return true;
    }
    let lower = line.to_lowercase();
    if lower.starts_with("let me ") {
        return !(lower.starts_with("let me know") || lower.starts_with("let me see"));
    }
    [
        "i'll ",
        "i will ",
        "shall i",
        "would you like",
        "do you want me to",
    ]
    .iter()
    .any(|lead| lower.starts_with(lead))
}

/// Match `candidateFragment` in the bridge. Short commands can be complete even with a period.
fn fragment(text: &str) -> bool {
    let stem = text.trim_end_matches('.');
    if stem
        .strip_prefix(['v', 'V'])
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()))
    {
        return true;
    }
    if stem == text {
        return false;
    }
    let digits = stem
        .strip_prefix(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(stem);
    if digits.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return true;
    }
    match stem.to_ascii_lowercase().as_str() {
        "go" | "do" | "ok" | "no" | "yes" | "run" | "try" | "fix" | "add" | "ask" | "why"
        | "how" => false,
        "e.g" | "i.e" => true,
        _ => stem.len() <= 3 && stem.bytes().all(|b| b.is_ascii_alphanumeric()),
    }
}

/// Match the bridge's `candidateKey`. Preserve meaningful punctuation (C++ vs C#) and word boundaries.
/// A suggestion can be sent directly, so never return a composer command or queue shorthand.
fn candidate_key(text: &str) -> Option<String> {
    if fragment(text) {
        return None;
    }
    let text = text.trim_end_matches(['.', '!', '?', '。', '！', '？', ' ']);
    if text.starts_with(['/', '!', '$'])
        || text.starts_with("->")
        || text.starts_with("=>")
        || !text.chars().any(char::is_alphanumeric)
        || text.eq_ignore_ascii_case("none")
    {
        return None;
    }
    let mut key = String::new();
    for word in text.split_whitespace() {
        if !(key.is_empty() || key.ends_with(cjk) && word.starts_with(cjk)) {
            key.push(' ');
        }
        key.extend(word.chars().flat_map(char::to_lowercase));
    }
    Some(key)
}

/// Keeps a line within its script's limit: whole, else its first sentence when that fits, else nothing. Never cut at a
/// comma or a word, which would send a different, unfinished request.
fn fit(line: &str) -> Option<String> {
    let max = if line.chars().any(cjk) {
        MAX_CANDIDATE_CHARS_CJK
    } else {
        MAX_CANDIDATE_CHARS
    };
    if line.chars().count() <= max {
        return Some(line.to_owned());
    }
    let end = line
        .char_indices()
        .find(|&(at, c)| {
            matches!(c, '。' | '？' | '！')
                || (matches!(c, '.' | '?' | '!') && line[at + 1..].starts_with(char::is_whitespace))
        })
        .map(|(at, c)| at + c.len_utf8())?;
    let first = line[..end].trim();
    (first.chars().count() <= max && !first.is_empty()).then(|| first.to_owned())
}

/// Like the bridge's `candidateLines`, accept an array of messages but never show JSON as a suggestion.
fn candidate_lines(reply: &str) -> Vec<String> {
    let body = reply.trim();
    let body = if body.starts_with("```") {
        body.split_once('\n')
            .map_or("", |(_, rest)| rest.trim_end_matches("```").trim())
    } else {
        body
    };
    // A label such as "[CI] ..." still starts an ordinary line.
    let label = body
        .strip_prefix('[')
        .and_then(|line| line.split_once(']'))
        .is_some_and(|(tag, rest)| {
            !tag.contains(['"', '\n']) && rest.starts_with(char::is_whitespace)
        });
    if !body.starts_with(['[', '{']) || label {
        return reply.lines().map(str::to_owned).collect();
    }
    let Ok(parsed) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = parsed.get("candidates").unwrap_or(&parsed).as_array() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(Value::as_str)
        .filter(|line| !line.contains(['\n', '\r']))
        .map(str::to_owned)
        .collect()
}

/// The model's reply → up to [`MAX_CANDIDATES`] one-line candidates, best first, deduplicated (`cleanCandidates` in
/// small). A line in the assistant's voice, naming the request's own tags or over the limit is dropped; a Korean line
/// is held to the user's register (`matchRegister`: a casual user's polite end becomes 반말 or the line goes), and a
/// line restating a message the user already sent (`SentMessages.isCopy`) or asking for work in hand
/// ([`work_in_hand`], `WorkInHand`) is dropped.
pub(super) fn candidates(
    reply: &str,
    history: &[HistoryMessage],
    children: &[Child],
) -> Vec<String> {
    let typed = typed(history);
    let sent = SentMessages::new(typed.iter().copied());
    let work = WorkInHand::new(&work_in_hand(history, children), typed.iter().copied());
    let register = register(history);
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in candidate_lines(reply) {
        let mut line = raw.trim();
        if line.starts_with("->") || line.starts_with("```") {
            continue;
        }
        line = line
            .trim_start_matches(['-', '*', '•', '·', '>'])
            .trim_start();
        // A dot needs a separator: "1. ..." is numbered, "0.18.9" is a version.
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        let rest = &line[digits..];
        if (1..=2).contains(&digits)
            && (rest.starts_with([')', ':'])
                || rest
                    .strip_prefix('.')
                    .is_some_and(|after| after.starts_with(char::is_whitespace)))
        {
            line = line[digits + 1..].trim_start();
        }
        let line = line
            .trim_matches(|c: char| {
                matches!(c, '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '「' | '」')
            })
            .trim();
        if line.is_empty()
            || line.contains('<')
            || line.contains("app-state")
            || line.contains("user-style")
            || line.ends_with(':')
            || assistant_voice(line)
            || mojibake(line)
        {
            continue;
        }
        // Before the length limit: 반말 is shorter, so a converted line may fit where the polite one did not.
        let Some(line) = voice::match_register(line, register).and_then(|line| fit(&line)) else {
            continue;
        };
        let Some(key) = candidate_key(&line) else {
            continue;
        };
        if seen.contains(&key) || sent.is_copy(&line) || work.has(&line) {
            continue;
        }
        seen.push(key);
        out.push(line);
        if out.len() == MAX_CANDIDATES {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(pairs: &[(&str, &str)]) -> Vec<HistoryMessage> {
        pairs
            .iter()
            .map(|(role, content)| HistoryMessage {
                attribution: None,
                role: (*role).to_owned(),
                content: (*content).to_owned(),
            })
            .collect()
    }

    #[test]
    fn the_request_follows_the_last_reply_and_never_quotes_the_user() {
        let history = said(&[
            ("user", "로그인 버그 고쳐줘"),
            (
                "assistant",
                "로그인 폼의 검증 순서를 고쳤습니다. 테스트도 통과합니다.",
            ),
        ]);
        let request = request(&history, &[]).expect("a reply to follow up");
        assert!(request.contains("language: Korean"));
        assert!(request.contains("register: 반말"));
        assert!(request.contains("검증 순서를 고쳤습니다"));
        assert!(!request.contains("로그인 버그 고쳐줘"), "{request}");
        assert!(request.contains(&format!("at most {ASKED_CANDIDATE_CHARS_CJK} characters")));
    }

    #[test]
    fn no_request_without_a_reply_to_follow() {
        assert!(request(&said(&[("user", "hello")]), &[]).is_none());
        assert!(request(&[], &[]).is_none());
        // The user already wrote again: the reply is not the moment's last word.
        let history = said(&[("user", "a"), ("assistant", "b"), ("user", "c")]);
        assert!(request(&history, &[]).is_none());
    }

    #[test]
    fn quiet_answers_are_neither_a_follow_up_nor_context_for_the_next_one() {
        let mut history = said(&[
            ("user", "확인해줘"),
            ("assistant", "확인했습니다."),
            ("assistant", "Checked the feed.\n\n**NO_REPLY**"),
        ]);
        assert!(request(&history, &[]).is_none());
        history.extend(said(&[
            ("user", "무슨 뜻이야?"),
            ("assistant", "NO_REPLY는 조용히 끝내는 표시입니다."),
        ]));
        let prompt = request(&history, &[]).unwrap();
        assert!(!prompt.contains("Checked the feed."));
        assert!(prompt.contains("확인했습니다."));
        assert!(prompt.contains("NO_REPLY는 조용히 끝내는 표시입니다."));
    }

    #[test]
    fn an_english_conversation_asks_in_its_own_language() {
        let history = said(&[
            ("user", "fix the login bug"),
            ("assistant", "Fixed the validation order."),
        ]);
        let request = request(
            &history,
            &[Child {
                title: "Review PR".into(),
                waiting: true,
            }],
        )
        .unwrap();
        assert!(request.contains("the language the user writes in"));
        assert!(!request.contains("register:"));
        assert!(request.contains("sessions-waiting-for-an-answer: Review PR"));
    }

    #[test]
    fn registers_follow_the_majority_of_the_users_endings() {
        let polite = said(&[
            ("user", "이거 확인해 주세요"),
            ("user", "고마워요"),
            ("user", "테스트 돌려줘"),
        ]);
        assert_eq!(register(&polite), Some(Register::Polite));
        let casual = said(&[("user", "이거 확인해줘"), ("user", "테스트 돌려봐")]);
        assert_eq!(register(&casual), Some(Register::Casual));
        assert_eq!(register(&said(&[("user", "README")])), None);
    }

    #[test]
    fn candidates_are_cleaned_ranked_and_capped() {
        let history = said(&[("user", "Run the tests"), ("assistant", "Done.")]);
        let reply = "1. Run the tests\n- \"Open a PR for this\"\n2) I'll deploy it now\n\n* Check the CI logs\n\
                     Check the CI logs\nWhat about the docs?\nOne more extra line";
        assert_eq!(
            candidates(reply, &history, &[]),
            vec![
                "Open a PR for this",
                "Check the CI logs",
                "What about the docs?"
            ]
        );
    }

    #[test]
    fn actionable_chips_are_distinct_and_never_composer_commands() {
        let reply = "1. !test\n- /reset\n$foo\n-> foo\n=> bar\nNONE\n...\n로그 보여줘\n로그보여 줘?\nCheck C++\ncheck   C++!\nCheck C#";
        assert_eq!(
            candidates(reply, &[], &[]),
            vec!["로그 보여줘", "Check C++", "Check C#"]
        );
    }

    #[test]
    fn a_dot_inside_a_version_file_or_decimal_never_ends_a_suggestion() {
        let history = said(&[("assistant", "v0.18.10 배포")]);
        let status = "v0.18.10 배포 진행 상황 알려줘";
        assert_eq!(candidates(status, &history, &[]), [status]);
        for first in [
            status,
            "0.18.9 변경 사항 알려줘",
            "file.ts 수정해줘",
            "Compare 1.25 and 2.5",
        ] {
            let tail = "word ".repeat(20);
            assert_eq!(
                candidates(&format!("{first}. {tail}"), &history, &[]),
                [format!("{first}.")]
            );
            assert!(candidates(&format!("{first} {tail}"), &history, &[]).is_empty());
        }
    }

    #[test]
    fn fragments_make_room_for_the_next_complete_request() {
        let lines =
            "1. \"v0.\"\r\n2.\r\nV12.\nv0.18.\netc.\nab.\nabc.\n- 계속해\nContinue\nGo ahead";
        assert_eq!(
            candidates(lines, &[], &[]),
            ["계속해", "Continue", "Go ahead"]
        );
        assert_eq!(
            candidates("진행해\n테스트 돌려줘\nRun.", &[], &[]),
            ["진행해", "테스트 돌려줘", "Run."]
        );
    }

    #[test]
    fn structured_answers_are_cleaned_one_message_at_a_time() {
        let lines = json!([null, "v0.", 1, "/reset", "계속해", "Continue"]);
        for reply in [
            lines.to_string(),
            format!("```json\n{}\n```", json!({ "candidates": lines })),
        ] {
            assert_eq!(candidates(&reply, &[], &[]), ["계속해", "Continue"]);
        }
        assert!(candidates(r#"["v0.", "Che"#, &[], &[]).is_empty());
        assert_eq!(
            candidates("[CI] 로그 확인해줘\nContinue", &[], &[]),
            ["[CI] 로그 확인해줘", "Continue"]
        );
    }

    #[test]
    fn an_overlong_candidate_keeps_its_first_sentence_or_goes() {
        let history = said(&[("assistant", "ok")]);
        let long = format!("Ship it. {}", "word ".repeat(20));
        assert_eq!(candidates(&long, &history, &[]), vec!["Ship it."]);
        let no_stop = "word ".repeat(20);
        assert!(candidates(&no_stop, &history, &[]).is_empty());
        let korean = "가".repeat(MAX_CANDIDATE_CHARS_CJK + 1);
        assert!(candidates(&korean, &history, &[]).is_empty());
        let fits = "가".repeat(MAX_CANDIDATE_CHARS_CJK);
        assert_eq!(candidates(&fits, &history, &[]), vec![fits.clone()]);
    }

    #[test]
    fn assistant_voice_lines_are_dropped() {
        let history = said(&[("assistant", "ok")]);
        let reply = "테스트 결과 알려드릴게요\nWould you like me to continue?\nLet me know the result\n로그 보여줘";
        assert_eq!(
            candidates(reply, &history, &[]),
            vec!["Let me know the result", "로그 보여줘"]
        );
    }

    #[test]
    fn mojibake_lines_are_refused_and_real_latin_text_is_not() {
        assert!(mojibake("ì•Œê² ì–´ í™•ì¸"));
        for clean in ["„Straße“", "café…", "ação", "로그 보여줘", "Ship it."] {
            assert!(!mojibake(clean), "{clean}");
        }
        let history = said(&[("assistant", "ok")]);
        assert_eq!(
            candidates(
                "ì•Œê² ì–´ í™•ì¸
로그 보여줘",
                &history,
                &[]
            ),
            vec!["로그 보여줘"]
        );
    }

    /// #263: suggestions offered work the reply said it was doing, or a session the main agent opened was doing.
    #[test]
    fn work_in_hand_is_never_suggested_again() {
        let doing = "엔딩 로고를 정중앙에 깔끔하게 배치하는 중이에요. 모바일 화면 미리보기도 같이 뽑고 있어요.";
        let history = said(&[("user", "엔딩 화면 손봐줘"), ("assistant", doing)]);
        let reply = "엔딩 로고 정중앙에 깔끔하게 배치해줘\n모바일 화면 미리보기도 같이 뽑아줘\n데스크톱 해상도에서도 로고 위치 확인해줘";
        assert_eq!(
            candidates(reply, &history, &[]),
            vec!["데스크톱 해상도에서도 로고 위치 확인해줘"]
        );
        let commas = said(&[
            ("user", "엔딩 화면 손봐줘"),
            (
                "assistant",
                "엔딩 로고는 정중앙에 깔끔하게 배치했고, 모바일 화면 미리보기도 같이 뽑았어요.",
            ),
        ]);
        assert!(candidates("모바일 화면 미리보기도 같이 뽑아줘", &commas, &[]).is_empty());
        let opened = [Child {
            title: "인트로 음악 교체".into(),
            waiting: false,
        }];
        let quiet = said(&[
            ("user", "엔딩 화면 손봐줘"),
            ("assistant", "나눠 맡겼어요."),
        ]);
        assert!(candidates("인트로 음악도 교체해줘", &quiet, &opened).is_empty());
        assert_eq!(
            candidates("라이트 모드 스크린샷도 찍어줘", &quiet, &opened),
            vec!["라이트 모드 스크린샷도 찍어줘"]
        );
        let request = request(&history, &[]).unwrap();
        assert!(
            request.contains("First rule, above every other"),
            "{request}"
        );
    }

    #[test]
    fn work_not_claimed_offered_or_put_as_a_choice_stays_suggestable() {
        let keeps = |reply: &str, candidate: &str| {
            let history = said(&[("user", "엔딩 화면 손봐줘"), ("assistant", reply)]);
            candidates(candidate, &history, &[]) == vec![candidate.to_owned()]
        };
        assert!(keeps(
            "로고는 옮겼어요. 아직 모바일 화면 미리보기는 만들지 않았어요.",
            "모바일 화면 미리보기도 만들어줘"
        ));
        assert!(keeps(
            "로고는 옮겼어요. 다음으로 릴리스 노트를 정리할 수 있어요.",
            "릴리스 노트 정리해줘"
        ));
        assert!(keeps(
            "- A: 로고를 정중앙에 배치\n- B: 로고를 좌측 하단에 배치\n\n어느 쪽으로 할까요?",
            "로고를 정중앙에 배치해줘"
        ));
        // Short generic steps stay worth suggesting after work that named them.
        assert!(keeps(
            "테스트를 돌렸어요. 모두 통과했어요.",
            "테스트 돌려줘"
        ));
    }

    #[test]
    fn the_gate_asks_once_per_moment_unless_forced() {
        let mut suggest = Suggest::default();
        assert!(!suggest.may_ask(false), "no finished turn yet");
        suggest.moment = 1;
        assert!(suggest.may_ask(false));
        suggest.asked = Some(1);
        assert!(!suggest.may_ask(false));
        assert!(suggest.may_ask(true));
        suggest.drafting = true;
        assert!(!suggest.may_ask(true));
        suggest.drafting = false;
        suggest.shown = false;
        assert!(!suggest.may_ask(true));
        suggest.shown = true;
        suggest.enabled = false;
        assert!(!suggest.may_ask(true));
    }

    #[test]
    fn settings_and_children_read_as_the_contracts_say() {
        assert!(enabled_of(&json!({})));
        assert!(!enabled_of(&json!({ "suggestions": false })));
        assert!(enabled_of(&json!({ "suggestions": "no" })));
        let children = children_of(
            &json!({ "children": [{ "title": " A " , "waiting": true }, { "title": "" }, { "x": 1 }] }),
        );
        assert_eq!(
            children,
            vec![Child {
                title: "A".into(),
                waiting: true
            }]
        );
        let state = Suggest::default().state(true);
        assert_eq!(state["suggestions"], true);
        assert_eq!(state["inline"], false);
        assert_eq!(state["requests"]["suggest"], 0);
        assert!(state.get("last").is_none());
    }
}
