//! Automatic session titles for tabs on another backend (Provider CLI, Direct API).
//!
//! An OMP tab is named inside its omp by the gui-bridge (`resources/gui-bridge/modes/auto-title*`, stock's
//! `generateTitle`). A tab on another backend runs no omp and no bridge, so it was never named: its strip and sidebar
//! row stayed "New session #N" and the ✨ button and a rename were refused as OMP-only commands. This is that feature
//! for those tabs, in the core, with the bridge's limits and examples (`auto-title-core.ts` `titleLanguageLine`,
//! `titleFits`, `conciseTitle`): a copy, because neither omp nor the bridge runs for these tabs.
//!
//! - **Who asks**: the `fastHelper` orchestration role (omp's `smol` slot holds the same pick; an OMP one runs a
//!   throwaway `omp` of its own), then the tab's own account and model, each once, through its own adapter in a
//!   throwaway session ([`SessionSpec::ephemeral`], [`SessionSpec::disable_tools`]): read-only, no tool, nothing kept in Momo's journals or the
//!   backend's own history where it can skip it, in a fresh empty folder of its own outside every project that goes
//!   with the request. Nothing usable within [`ASK_TIMEOUT`] per model and [`JOB_BUDGET`] in all (offline, no
//!   credentials, a refusal, mojibake) → a title cut from the first message itself ([`heuristic_title`]). Never a
//!   toast.
//! - **Called off**: the lane holds the running request's [`TitleCancel`]; a typed name, ⌘N, a newer ✨, the tab's
//!   close and a ✨ caller that gave up stop it and its throwaway session at once, and nothing is applied. Settings ›
//!   Session titles switched off meanwhile stops an automatic request before its next model and before it applies.
//! - **Who owns it**: the title and its source ride the resume handle (`metadata.sessionTitle`,
//!   `metadata.sessionTitleSource`), which the pool saves with the tab, so the name survives a restart, a sleep and a
//!   reopen. A name the person typed (`set_session_name`) is never replaced, and a named session is not named again;
//!   only ✨ (`regenerate_session_title`) asks for a fresh automatic one.
//! - **When**: after the first turn of an untitled session started, in the background, while the prefs' `autoTitle`
//!   (Settings › Agent behavior › Session titles, default on) allows it. The chat stream never waits for it.

use crate::agent::journal::usable_session_title;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::agent::{
    AdapterRegistry, AgentEvent, ApprovalMode, BackendId, DirectApiConfig, ResumeHandle,
    SessionSpec, TurnInput,
};

/// The handle's metadata key holding the session's title.
pub(super) const TITLE_KEY: &str = "sessionTitle";
/// The handle's metadata key saying who set it ([`TitleSource`]).
pub(super) const TITLE_SOURCE_KEY: &str = "sessionTitleSource";
/// The prefs switch the bridge reads too (`AUTO_TITLE_PREF`, `auto-title-contracts.ts`); absent = on.
pub(super) const AUTO_TITLE_PREF: &str = "autoTitle";

/// How long one title model may take, from its start to its answer.
pub(super) const ASK_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a whole title request may take, every model it asks included. Its throwaway session's stop
/// ([`STOP_TIMEOUT`]) still fits inside the ✨ request's own wait (`regenerate_session_title`, 55 s in
/// `src/shared/rpc-client.ts`), so a ✨ always hears the request's real end.
pub(super) const JOB_BUDGET: Duration = Duration::from_secs(45);
/// How long a throwaway session may take to stop.
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// `TITLE_MAX_WORDS`, `TITLE_MAX_CJK_CHARS`, `TITLE_MAX_CHARS`, `TITLE_HARD_*` of `auto-title-core.ts`.
const TITLE_MAX_WORDS: usize = 4;
const TITLE_MAX_CJK_CHARS: usize = 12;
const TITLE_MAX_CHARS: usize = 30;
const TITLE_HARD_CJK_CHARS: usize = 14;
const TITLE_HARD_CHARS: usize = 32;
/// The most of the first message the title model reads.
const INPUT_MAX_CHARS: usize = 2_000;

/// Generic Korean words a title over the hard cap loses before any other word (`CJK_FILLER`).
const CJK_FILLER: [&str; 6] = ["화면", "메시지", "로직", "기능", "관련", "부분"];
/// English words a cut title must not end on (`DANGLING`).
const DANGLING: [&str; 17] = [
    "a", "an", "the", "and", "or", "but", "of", "for", "with", "without", "to", "in", "on", "at",
    "by", "from", "into",
];

/// Who set a session's title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TitleSource {
    /// Generated: ✨ may replace it.
    Auto,
    /// Typed by the person: nothing automatic replaces it.
    User,
}

impl TitleSource {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::User => "user",
        }
    }

    /// A saved source: `auto` is automatic; anything else (unknown origin too) is the person's, never overwritten.
    pub(super) fn parse(source: Option<&str>) -> Self {
        if source == Some("auto") {
            Self::Auto
        } else {
            Self::User
        }
    }
}

/// A session's title and who set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SessionTitle {
    pub text: String,
    pub source: TitleSource,
}

impl SessionTitle {
    /// The title a saved handle carries; a handle with none (or an empty one) has none.
    pub(super) fn of_handle(handle: &ResumeHandle) -> Option<Self> {
        let text = handle.metadata.get(TITLE_KEY)?.trim();
        if !usable_session_title(text) {
            return None;
        }
        let source = TitleSource::parse(handle.metadata.get(TITLE_SOURCE_KEY).map(String::as_str));
        Some(Self {
            text: text.to_owned(),
            source,
        })
    }

    /// Writes `title` onto `handle` (none: removes it).
    pub(super) fn stamp(title: Option<&Self>, handle: &mut ResumeHandle) {
        match title {
            Some(title) => {
                handle.metadata.insert(TITLE_KEY.into(), title.text.clone());
                handle
                    .metadata
                    .insert(TITLE_SOURCE_KEY.into(), title.source.as_str().into());
            }
            None => {
                handle.metadata.remove(TITLE_KEY);
                handle.metadata.remove(TITLE_SOURCE_KEY);
            }
        }
    }
}

/// A name the person typed for a tab of another backend whose lane is not running (an asleep tab): its handle carries
/// it as the lane's own rename would (`set_session_name`), so the next start shows it and nothing names it over.
/// Answers the source the tab's layout keeps beside the title (`titleSource`).
pub fn stamp_typed_title(text: &str, handle: Option<&mut ResumeHandle>) -> &'static str {
    let title = SessionTitle {
        text: text.to_owned(),
        source: TitleSource::User,
    };
    if let Some(handle) = handle {
        SessionTitle::stamp(Some(&title), handle);
    }
    title.source.as_str()
}

/// The frame every window, the pool and a paired computer learn a tab's title from (as omp's own rename sends it).
/// `titleSource` lets the pool save a title with the tab's layout before the backend gave the session a handle to
/// carry it (a name typed before the first message).
pub(super) fn title_frame(title: Option<&SessionTitle>) -> Value {
    json!({
        "type": "session_info_update",
        "title": title.map(|title| title.text.as_str()),
        "titleSource": title.map(|title| title.source.as_str()),
    })
}

/// Whether this profile's prefs allow automatic titles (`autoTitle`, default on).
pub(super) fn enabled_in(user_data: &Path) -> bool {
    let file = user_data.join("prefs.json");
    !matches!(
        crate::prefs::get(&file.to_string_lossy(), AUTO_TITLE_PREF),
        Ok(Some(Value::Bool(false)))
    )
}

/// Windows-1252's characters for the bytes 0x80–0x9F (`CP1252_BYTE`); every other byte from 0x80 up is the Latin-1
/// character of that code.
const CP1252_HIGH: [(char, u8); 27] = [
    ('€', 0x80),
    ('‚', 0x82),
    ('ƒ', 0x83),
    ('„', 0x84),
    ('…', 0x85),
    ('†', 0x86),
    ('‡', 0x87),
    ('ˆ', 0x88),
    ('‰', 0x89),
    ('Š', 0x8a),
    ('‹', 0x8b),
    ('Œ', 0x8c),
    ('Ž', 0x8e),
    ('‘', 0x91),
    ('’', 0x92),
    ('“', 0x93),
    ('”', 0x94),
    ('•', 0x95),
    ('–', 0x96),
    ('—', 0x97),
    ('˜', 0x98),
    ('™', 0x99),
    ('š', 0x9a),
    ('›', 0x9b),
    ('œ', 0x9c),
    ('ž', 0x9e),
    ('Ÿ', 0x9f),
];

/// The byte a Windows-1252 (or Latin-1) reading turned into `c`; none for ASCII and the rest (`byteOf`).
fn byte_of(c: char) -> Option<u32> {
    let code = u32::from(c);
    if (0x80..=0xff).contains(&code) {
        return Some(code);
    }
    CP1252_HIGH
        .iter()
        .find(|(high, _)| *high == c)
        .map(|(_, byte)| u32::from(*byte))
}

/// `isUtf8Mojibake` (`resources/gui-bridge/mojibake.ts`, which automatic titles on an OMP tab go through): UTF-8 a
/// model wrote as Windows-1252 ("지금" as "ì§€ê¸ˆ"), at least two whole sequences of three or four bytes, or of two
/// led by Â or Ã. Real Latin-script text never forms them. A copy, because the bridge does not run for these tabs;
/// pinned to `src/main/bridge-mojibake.test.ts`'s cases.
pub(super) fn is_utf8_mojibake(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    let mut found = 0;
    let mut index = 0;
    while index < chars.len() {
        let at = index;
        index += 1;
        let Some(lead) = byte_of(chars[at]) else {
            continue;
        };
        let tail = match lead {
            0xc2..=0xc3 => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => 0,
        };
        if tail == 0 || at + tail >= chars.len() {
            continue;
        }
        // The lead byte's payload bits: 5 for a two-byte sequence, 4 for three, 3 for four.
        let mut point = lead & (0xff >> (tail + 2));
        let mut whole = true;
        for offset in 1..=tail {
            match byte_of(chars[at + offset]) {
                Some(next) if next <= 0xbf => point = (point << 6) | (next & 0x3f),
                _ => {
                    whole = false;
                    break;
                }
            }
        }
        // Overlong forms, surrogates and code points past U+10FFFF are no UTF-8 at all.
        if !whole
            || (tail == 2 && (point < 0x800 || (0xd800..=0xdfff).contains(&point)))
            || (tail == 3 && !(0x10000..=0x10ffff).contains(&point))
        {
            continue;
        }
        found += 1;
        if found == 2 {
            return true;
        }
        index = at + tail + 1;
    }
    false
}

fn is_cjk_char(c: char) -> bool {
    matches!(c,
        '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7A3}' // Hangul
        | '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' // Hiragana, Katakana
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}') // Han
}

fn is_cjk(text: &str) -> bool {
    text.chars().any(is_cjk_char)
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

fn is_word(word: &str) -> bool {
    word.chars().any(char::is_alphanumeric)
}

fn dangling(word: &str) -> bool {
    DANGLING.iter().any(|d| d.eq_ignore_ascii_case(word))
}

/// What the title model names a session from, given its first message: a brief another session's agent sent
/// (`<momo-agent-message>`) is its `Title:` line, else its first line (`titleInput`); anything else is the message.
/// None for a message with nothing in it.
pub(super) fn title_input(message: &str) -> Option<String> {
    let message = super::bot_rules::owner_words(message);
    let text = crate::agentctl::service::wrap::agent_task_title(message)
        .map(|task| task.trim_end_matches('…').to_owned())
        .unwrap_or_else(|| message.to_owned());
    let text = text.trim();
    if !usable_session_title(text) {
        return None;
    }
    Some(text.chars().take(INPUT_MAX_CHARS).collect())
}

/// The one request to the title model: `titleLanguageLine`'s rules, then the message to name.
pub(super) fn title_prompt(input: &str) -> String {
    format!(
        "Name this chat session from the user's first message below. Reply with the title alone on one line: do not \
answer the message, do not use any tool.\n\n\
Language, length and form: write the title in the language the user writes in (a Korean message gets a Korean title). \
Make it a plain noun phrase that summarizes the task: 2-{TITLE_MAX_WORDS} words, never more, and at most \
{TITLE_MAX_CJK_CHARS} characters in Korean, Chinese or Japanese or {TITLE_MAX_CHARS} characters otherwise, spaces \
included. Keep the subject and the head noun; drop modifiers and generic words (화면, 메시지, 로직, 기능, \"with …\"), \
for example \"로그인 비밀번호 에러 메시지 버그 수정\" → \"로그인 오류 수정\", \"CSV export empty with filters\" → \
\"Empty CSV export\". The title is plain text: no punctuation, quotes, markdown or emoji, no filler words. Keep code \
identifiers, file names and proper nouns as the user wrote them.\n\n<message>\n{input}\n</message>"
    )
}

/// A line that says nothing: a tag on its own, a rule, a code fence.
fn noise_line(line: &str) -> bool {
    let line = line.trim();
    line.is_empty()
        || line.starts_with("```")
        || (line.starts_with('<') && line.ends_with('>'))
        || (line.chars().count() >= 3 && line.chars().all(|c| "-*_=~".contains(c)))
}

const QUOTES: &[char] = &[
    '"', '\'', '`', '“', '”', '‘', '’', '«', '»', '「', '」', '『', '』', '《', '》', '*',
];
const TRAILING: &[char] = &[
    '.', ',', ':', ';', '!', '?', '。', '、', '！', '？', '…', '-', '–', '—', '/', '&',
];

/// One line as plain title text: no list or heading marker, label, quotes, markdown or trailing punctuation, one space
/// between words.
fn plain(line: &str) -> String {
    let mut text = line
        .trim()
        .trim_start_matches(['#', '>', '-', '*', '•', '+', ' ', '\t'])
        .trim();
    for label in ["title:", "제목:", "title -", "제목 -"] {
        if text.len() >= label.len()
            && text.is_char_boundary(label.len())
            && text[..label.len()].eq_ignore_ascii_case(label)
        {
            text = text[label.len()..].trim();
        }
    }
    let cleaned: String = text
        .chars()
        .filter(|c| !QUOTES.contains(c) && !c.is_control())
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    words
        .join(" ")
        .trim_matches(|c: char| TRAILING.contains(&c) || c.is_whitespace())
        .to_owned()
}

/// `conciseTitle`: whole up to the hard cap; a longer one is cut to whole words, never with an ellipsis. In Korean,
/// Chinese or Japanese the generic words go first, then the leading words (the head noun comes last); otherwise the
/// trailing ones, never ending on an English function word.
pub(super) fn concise_title(title: &str) -> String {
    let words: Vec<&str> = title.split_whitespace().collect();
    let cjk = is_cjk(title);
    let cap = if cjk {
        TITLE_HARD_CJK_CHARS
    } else {
        TITLE_HARD_CHARS
    };
    let joined = |kept: &[&str]| kept.join(" ");
    if chars(&joined(&words)) <= cap {
        return joined(&words);
    }
    let mut kept = words;
    if cjk {
        while kept.len() > 1 && chars(&joined(&kept)) > cap {
            let Some(filler) = kept.iter().position(|w| CJK_FILLER.contains(w)) else {
                break;
            };
            kept.remove(filler);
        }
        while kept.len() > 1 && chars(&joined(&kept)) > cap {
            kept.remove(0);
        }
        while kept.len() > 1 && !is_word(kept[0]) {
            kept.remove(0);
        }
    } else {
        while kept.len() > 1 && chars(&joined(&kept)) > cap {
            kept.pop();
        }
        while kept.len() > 1 && kept.last().is_some_and(|w| !is_word(w) || dangling(w)) {
            kept.pop();
        }
    }
    // One word longer than the cap stays whole, but a title is never a paragraph.
    joined(&kept).chars().take(TITLE_HARD_CHARS * 2).collect()
}

/// The model's answer as a title: the `<title>` it wrapped or its first meaningful line, plain, cut to the hard cap.
/// None for an answer with no title in it. UTF-8 the model wrote as Windows-1252 is no title (the bridge's `concise` refuses it too).
pub(super) fn clean_title(answer: &str) -> Option<String> {
    let inner = match (answer.find("<title>"), answer.find("</title>")) {
        (Some(start), Some(end)) if end > start => &answer[start + "<title>".len()..end],
        _ => answer,
    };
    if is_utf8_mojibake(inner) {
        return None;
    }
    let line = inner.lines().find(|line| !noise_line(line))?;
    let text = plain(line);
    if !is_word(&text) || !usable_session_title(&text) {
        return None;
    }
    Some(concise_title(&text))
}

/// Public display label only. It does not set a title source or suppress automatic naming.
pub fn catalog_prompt_title(prompt: &str) -> Option<String> {
    let input = crate::agent::service::redact_secrets(&title_input(prompt)?);
    heuristic_title(&input).or_else(|| {
        Some(
            input
                .lines()
                .next()?
                .trim()
                .chars()
                .take(TITLE_MAX_CHARS)
                .collect(),
        )
    })
}

/// A title cut from the first message itself, for when no model answers: its first meaningful line, plain, from the
/// start up to the words and characters a title may have (never an ellipsis; a first word past the cap is cut).
pub(super) fn heuristic_title(input: &str) -> Option<String> {
    let line = input.lines().find(|line| !noise_line(line))?;
    let text = plain(line);
    if !is_word(&text) || !usable_session_title(&text) {
        return None;
    }
    let cap = if is_cjk(&text) {
        TITLE_MAX_CJK_CHARS
    } else {
        TITLE_MAX_CHARS
    };
    let mut kept: Vec<&str> = Vec::new();
    for word in text.split_whitespace() {
        let next = chars(&kept.join(" ")) + usize::from(!kept.is_empty()) + chars(word);
        if kept.len() == TITLE_MAX_WORDS || next > cap {
            break;
        }
        kept.push(word);
    }
    if kept.is_empty() {
        return Some(text.chars().take(cap).collect());
    }
    while kept.len() > 1 && kept.last().is_some_and(|w| !is_word(w) || dangling(w)) {
        kept.pop();
    }
    let out = kept
        .join(" ")
        .trim_matches(|c: char| TRAILING.contains(&c))
        .to_owned();
    is_word(&out).then_some(out)
}

/// One account and model a title can be asked of. No `Debug`: the environment may hold credentials.
#[derive(Clone)]
pub(super) struct TitleTarget {
    pub backend: BackendId,
    pub account_id: Option<String>,
    pub model: Option<String>,
    pub sub_provider: Option<String>,
    pub isolated_env: BTreeMap<String, String>,
    pub api_config: Option<DirectApiConfig>,
}

impl TitleTarget {
    fn same_as(&self, other: &Self) -> bool {
        self.backend == other.backend
            && self.account_id == other.account_id
            && self.model == other.model
            && self.sub_provider == other.sub_provider
    }

    fn spec(&self, cwd: &Path) -> SessionSpec {
        // Unique per request in this process: the adapter keys its live sessions by this id, and two tabs may ask at once.
        let seq = TITLE_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let mut spec = SessionSpec::new(format!("momo-title-{seq}"), cwd);
        spec.backend = Some(self.backend);
        spec.account_id.clone_from(&self.account_id);
        spec.model = if self.backend == BackendId::Omp {
            // A throwaway omp takes its model as the lane's spawn does: `<subProvider>/<model>`.
            super::lane::omp_model_selector(self.model.as_deref(), self.sub_provider.as_deref())
        } else {
            self.model.clone()
        };
        spec.sub_provider.clone_from(&self.sub_provider);
        spec.isolated_env.clone_from(&self.isolated_env);
        spec.api_config.clone_from(&self.api_config);
        // A title needs no tool and leaves nothing behind: reads only, no tool offered, no grant, no history.
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.allow_session_grants = false;
        spec.ephemeral = true;
        spec.disable_tools = true;
        spec
    }
}

/// `targets` without a repeat. An OMP target (an OMP `fastHelper`) stays: its own throwaway `omp` answers it.
pub(super) fn usable_targets(targets: Vec<TitleTarget>) -> Vec<TitleTarget> {
    let mut out: Vec<TitleTarget> = Vec::new();
    for target in targets {
        if out.iter().any(|t| t.same_as(&target)) {
            continue;
        }
        out.push(target);
    }
    out
}

/// Numbers each throwaway title session ([`TitleTarget::spec`]).
static TITLE_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);

/// Calls a running title request off. The lane holds one for the request it runs ([`TitleTask`]); the request checks
/// it before each model and while one runs, then stops that model's throwaway session and applies nothing.
#[derive(Clone)]
pub(super) struct TitleCancel(Arc<watch::Sender<bool>>);

impl TitleCancel {
    pub(super) fn new() -> Self {
        Self(Arc::new(watch::channel(false).0))
    }

    pub(super) fn cancel(&self) {
        self.0.send_replace(true);
    }

    pub(super) fn is_cancelled(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once the request is called off.
    pub(super) async fn cancelled(&self) {
        let mut seen = self.0.subscribe();
        let _ = seen.wait_for(|cancelled| *cancelled).await;
    }
}

/// The title request a lane runs now: its epoch, and the handle that calls it off, used when dropped (the tab closed,
/// a typed name, ⌘N, a newer ✨ took its place).
pub(super) struct TitleTask {
    pub epoch: u64,
    cancel: TitleCancel,
}

impl TitleTask {
    pub(super) fn new(epoch: u64, cancel: TitleCancel) -> Self {
        Self { epoch, cancel }
    }

    /// Whether it was called off from outside the lane (a ✨ caller that gave up).
    pub(super) fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

impl Drop for TitleTask {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// One title request, started by the lane and run off it.
pub(super) struct TitleJob {
    /// The session it names ([`super::agent_lane::AgentBackend`]'s title epoch): a new session drops the answer.
    pub epoch: u64,
    pub input: String,
    pub targets: Vec<TitleTarget>,
    pub registry: Arc<AdapterRegistry>,
    /// How long each model may take ([`ASK_TIMEOUT`]).
    pub timeout: Duration,
    /// How long the whole request may take ([`JOB_BUDGET`]).
    pub budget: Duration,
    /// ✨: replaces an automatic title, and a title the person typed, and asks whatever `autoTitle` says.
    pub force: bool,
    /// The profile whose prefs say whether automatic titles are on, read again before each fallback.
    pub user_data: PathBuf,
    /// Where each throwaway session's own empty folder is made: the OS temp folder, never used itself.
    pub scratch_root: PathBuf,
    pub cancel: TitleCancel,
}

impl TitleJob {
    /// The title: the first target's usable answer, else one cut from the message. None for a message with no words,
    /// and for a request called off or (an automatic one) switched off in Settings meanwhile.
    pub(super) async fn run(self) -> Option<String> {
        let prompt = title_prompt(&self.input);
        let deadline = Instant::now() + self.budget;
        for target in &self.targets {
            if self.stopped() || Instant::now() >= deadline {
                break;
            }
            // Each model runs in a fresh empty folder of its own, gone when this request is (its end, a call-off, a
            // panic). One that cannot be made skips that model: never a shared folder, never the temp folder itself.
            let Ok(scratch) = tempfile::Builder::new()
                .prefix("momo-title-")
                .tempdir_in(&self.scratch_root)
            else {
                continue;
            };
            let until = (Instant::now() + self.timeout).min(deadline);
            let answer = ask(
                &self.registry,
                target,
                &prompt,
                scratch.path(),
                until,
                &self.cancel,
            )
            .await;
            drop(scratch);
            if let Ok(answer) = answer
                && let Some(title) = clean_title(&answer)
            {
                return Some(title);
            }
        }
        if self.stopped() {
            return None;
        }
        heuristic_title(&self.input)
    }

    /// Whether the request stops here: called off, or (automatic, not ✨) Settings › Session titles switched off.
    fn stopped(&self) -> bool {
        self.cancel.is_cancelled() || (!self.force && !enabled_in(&self.user_data))
    }
}

/// Asks `target` for `prompt` in a throwaway session in `cwd` and returns what it wrote, by `until`. The session is
/// stopped and any journal of it removed whatever happened, a call-off included.
async fn ask(
    registry: &AdapterRegistry,
    target: &TitleTarget,
    prompt: &str,
    cwd: &Path,
    until: Instant,
    cancel: &TitleCancel,
) -> Result<String, String> {
    let adapter = registry
        .get(target.backend)
        .ok_or_else(|| format!("backend `{}` is not registered", target.backend))?;
    let mut spec = target.spec(cwd);
    crate::agent::backends::detect::with_host_tool_env(&mut spec.env).await;
    let mut session = tokio::select! {
        started = tokio::time::timeout_at(until, adapter.start(spec)) => started
            .map_err(|_| "the title model did not start in time".to_owned())?
            .map_err(|error| error.to_string())?,
        () = cancel.cancelled() => return Err("called off".to_owned()),
    };
    let mut native = session.resume_handle().map(|h| h.native_id.clone());
    let answer = async {
        let mut events = session
            .take_events()
            .ok_or_else(|| "the title session has no event stream".to_owned())?;
        let mut input = TurnInput::text(prompt);
        input.model_override.clone_from(&target.model);
        input.sub_provider.clone_from(&target.sub_provider);
        input.sub_provider_override = Some(target.sub_provider.clone());
        let send = adapter.send_turn(&session, input);
        tokio::pin!(send);
        let mut sent = false;
        let mut text = String::new();
        loop {
            tokio::select! {
                () = cancel.cancelled() => return Err("called off".to_owned()),
                result = &mut send, if !sent => {
                    result.map_err(|error| error.to_string())?;
                    sent = true;
                }
                event = events.recv() => match event {
                    None => return Err("the title session ended without an answer".to_owned()),
                    Some(AgentEvent::TextDelta { text: delta, .. }) => text.push_str(&delta),
                    Some(AgentEvent::TurnStarted { resume_handle: Some(handle), .. }) => {
                        native = Some(handle.native_id.clone());
                    }
                    Some(AgentEvent::TurnFinished { reason, resume_handle, .. }) => {
                        if let Some(handle) = resume_handle {
                            native = Some(handle.native_id.clone());
                        }
                        return if reason.delivered() {
                            Ok(text)
                        } else {
                            Err(format!("the title turn ended {reason:?}"))
                        };
                    }
                    Some(AgentEvent::ApprovalRequested { .. }) => {
                        return Err("the title model asked to use a tool".to_owned());
                    }
                    Some(AgentEvent::Error { message, .. }) => return Err(message),
                    Some(_) => {}
                },
            }
        }
    };
    let answer = tokio::time::timeout_at(until, answer)
        .await
        .unwrap_or_else(|_| Err("the title model did not answer in time".to_owned()));
    if let Some(handle) = session.resume_handle() {
        native = Some(handle.native_id.clone());
    }
    let _ = tokio::time::timeout(STOP_TIMEOUT, adapter.stop(&mut session)).await;
    // A throwaway session writes no journal ([`SessionSpec::ephemeral`]); one an older adapter wrote anyway goes.
    if let (Some(store), Some(native)) = (registry.journal_store(), native)
        && let Some(id) = AdapterRegistry::journal_id(target.backend, &native)
    {
        let _ = store.delete(&id, Some(target.backend));
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn omp_helper(model: &str, sub_provider: Option<&str>) -> TitleTarget {
        TitleTarget {
            backend: BackendId::Omp,
            account_id: Some("omp-1".into()),
            model: Some(model.into()),
            sub_provider: sub_provider.map(str::to_owned),
            isolated_env: BTreeMap::new(),
            api_config: None,
        }
    }

    /// An OMP `fastHelper` picked under a sub-provider reaches its throwaway omp as `<subProvider>/<modelId>`, the
    /// form the lane's own spawn passes, also when the model id holds a `/` of its own (OpenRouter's
    /// `anthropic/claude-sonnet-4-6`); a model that already starts with that sub-provider, or one with no
    /// sub-provider, as is.
    #[test]
    fn an_omp_helper_names_its_sub_provider_in_the_throwaway_omps_model() {
        let model_arg = |target: &TitleTarget| {
            let spec = target.spec(Path::new("/tmp/momo-title-x"));
            let args = crate::agent::omp_adapter::build_omp_command(
                PathBuf::from("omp"),
                &spec,
                None,
                None,
                false,
            )
            .args;
            let at = args.iter().position(|a| a == "--model").unwrap();
            args[at + 1].clone()
        };
        assert_eq!(
            model_arg(&omp_helper("claude-haiku-4-5", Some("anthropic"))),
            "anthropic/claude-haiku-4-5"
        );
        assert_eq!(
            model_arg(&omp_helper(
                "anthropic/claude-sonnet-4-6",
                Some("openrouter")
            )),
            "openrouter/anthropic/claude-sonnet-4-6"
        );
        assert_eq!(
            model_arg(&omp_helper(
                "openrouter/anthropic/claude-sonnet-4-6",
                Some("openrouter")
            )),
            "openrouter/anthropic/claude-sonnet-4-6"
        );
        assert_eq!(
            model_arg(&omp_helper("claude-haiku-4-5", None)),
            "claude-haiku-4-5"
        );
        // Another backend keeps the bare model id; its adapter takes the sub-provider on its own.
        let mut codex = omp_helper("gpt-5.4-mini", Some("openai"));
        codex.backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        assert_eq!(
            codex.spec(Path::new("/tmp/x")).model.as_deref(),
            Some("gpt-5.4-mini")
        );
    }

    /// Two title requests started in the same millisecond still get distinct session ids: the OMP adapter keys its
    /// live sessions by them, so a repeat would let one request stop the other's omp.
    #[test]
    fn every_throwaway_session_has_its_own_id() {
        let target = omp_helper("m", None);
        let ids: std::collections::HashSet<String> = (0..64)
            .map(|_| target.spec(Path::new("/tmp/x")).session_id)
            .collect();
        assert_eq!(ids.len(), 64);
    }

    #[test]
    fn a_handle_keeps_the_title_and_who_set_it() {
        let mut handle = ResumeHandle::new(
            BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode),
            "abc",
        );
        assert_eq!(SessionTitle::of_handle(&handle), None);
        let title = SessionTitle {
            text: "로그인 오류 수정".into(),
            source: TitleSource::Auto,
        };
        SessionTitle::stamp(Some(&title), &mut handle);
        assert_eq!(SessionTitle::of_handle(&handle), Some(title));
        handle
            .metadata
            .insert(TITLE_SOURCE_KEY.into(), "something".into());
        assert_eq!(
            SessionTitle::of_handle(&handle).map(|t| t.source),
            Some(TitleSource::User),
            "a title of unknown origin is never overwritten"
        );
        SessionTitle::stamp(None, &mut handle);
        assert!(handle.metadata.is_empty());
    }

    #[test]
    fn an_answer_loses_quotes_markdown_labels_and_extra_lines() {
        for (answer, title) in [
            ("\"Empty CSV export\"", "Empty CSV export"),
            ("**로그인 오류 수정**\n\n설명: 로그인…", "로그인 오류 수정"),
            ("# Title: Fix flaky tests.", "Fix flaky tests"),
            ("```\n`parse_args` 정리\n```", "parse_args 정리"),
            ("<title>결제 재시도</title>", "결제 재시도"),
            ("  \n「현황판 디자인」。", "현황판 디자인"),
            ("제목: 빌드 캐시", "빌드 캐시"),
        ] {
            assert_eq!(clean_title(answer).as_deref(), Some(title), "{answer:?}");
        }
        assert_eq!(clean_title(""), None);
        assert_eq!(clean_title("\"\"\n---"), None);
    }

    #[test]
    fn an_overlong_title_is_cut_to_whole_words_without_an_ellipsis() {
        assert_eq!(
            concise_title("Refactor the session title generator for the provider CLI backends"),
            "Refactor the session title"
        );
        // Korean: generic words go first, then leading words; the head noun stays.
        assert_eq!(
            concise_title("작업 현황판 화면 디자인 개선 관련 수정"),
            "현황판 디자인 개선 수정"
        );
        assert!(!concise_title("a very long english title that keeps on going").contains('…'));
    }

    #[test]
    fn continuation_prompts_and_model_echoes_are_never_titles() {
        for marker in [
            "[momo-retry-turn]",
            "[momo-restart-turn]",
            "[momo-mail:progress]",
        ] {
            let prompt = format!("  {marker}\nCarry on");
            assert_eq!(title_input(&prompt), None);
            assert_eq!(catalog_prompt_title(&prompt), None);
            assert_eq!(clean_title(&format!("<title>{marker}</title>")), None);
        }
        assert!(title_input("Explain [momo-retry-turn]").is_some());
    }

    #[test]
    fn the_fallback_title_is_the_first_line_cut_to_the_limits() {
        assert_eq!(
            heuristic_title("로그인 비밀번호 에러 메시지 버그 수정해줘\n자세히는…").as_deref(),
            Some("로그인 비밀번호 에러")
        );
        assert_eq!(
            heuristic_title("Please fix the CSV export when filters are on").as_deref(),
            Some("Please fix the CSV")
        );
        // Four words at most, never ending on a function word.
        assert_eq!(
            heuristic_title("```\n\n# Add dark mode to settings.").as_deref(),
            Some("Add dark mode")
        );
        assert_eq!(heuristic_title("   \n```"), None);
        assert_eq!(heuristic_title("!!!"), None);
    }

    #[test]
    fn a_brief_from_another_agent_is_named_from_its_title_line() {
        let wrapped = crate::agentctl::service::wrap::wrap_agent_message(
            "Title: 빌드 캐시 정리\n\n자세한 지시…",
            "부모",
            None,
        );
        assert_eq!(title_input(&wrapped).as_deref(), Some("빌드 캐시 정리"));
        assert_eq!(title_input("  hello  ").as_deref(), Some("hello"));
        assert_eq!(title_input("   "), None);
    }

    #[test]
    fn the_prompt_carries_the_message_and_the_bridges_limits() {
        let prompt = title_prompt("CSV export empty");
        assert!(prompt.contains("<message>\nCSV export empty\n</message>"));
        assert!(prompt.contains("2-4 words"));
        assert!(prompt.contains("at most 12 characters in Korean"));
    }

    /// `garbled` of `src/main/test-mojibake.ts`: `value`'s UTF-8 bytes read back as Windows-1252.
    pub(super) fn garbled(value: &str) -> String {
        value
            .bytes()
            .map(|byte| {
                CP1252_HIGH
                    .iter()
                    .find(|(_, high)| *high == byte)
                    .map_or_else(|| char::from(byte), |(c, _)| *c)
            })
            .collect()
    }

    /// `src/main/bridge-mojibake.test.ts`'s cases, so this copy says what the bridge's `isUtf8Mojibake` says.
    #[test]
    fn mojibake_is_caught_as_the_bridge_catches_it() {
        assert!(is_utf8_mojibake("ì•Œê² ì–´ ê·¸ëŸ¼ ê³„ì† ì§„í–‰í•´"));
        assert!(is_utf8_mojibake(
            "ì§€ê¸ˆ ì—ì´ì „íŠ¸ë“¤ ìƒíƒœ ë‹¤ì‹œ í•œë²ˆ ì •ë¦¬í•´ì¤˜"
        ));
        for text in [
            "지금 열린 탭들 상태 다시 한번 정리해줘",
            "テストを実行して",
            "修复登录错误",
            "ship it 🎉🚀",
            "été",
        ] {
            assert!(is_utf8_mojibake(&garbled(text)), "{text}");
        }
        let folded: String = garbled("지금 에이전트들 상태 다시 한번 정리해줘")
            .chars()
            .filter(|c| !('\u{80}'..='\u{9f}').contains(c))
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(is_utf8_mojibake(&folded));
        for text in [
            "지금 열린 탭들 상태 다시 한번 정리해줘",
            "テストを実行して",
            "ship it 🎉🚀 — “done” … ½ © 2026",
            "café… olé… déjà vu",
            "„Straße“ und „Grüße“",
            "São Paulo, ação, coração",
            "Ça marche très bien, naïve façade",
            "Ä Ö Ü ß ä ö ü",
            "‘quoted’ – en dash • bullet ™",
            "",
        ] {
            assert!(!is_utf8_mojibake(text), "{text}");
        }
        assert!(!is_utf8_mojibake("Ã©"));
        assert!(!is_utf8_mojibake("ì§"));
        assert!(!is_utf8_mojibake(&format!("{} and ì", garbled("지"))));
    }

    #[test]
    fn a_garbled_answer_is_no_title() {
        assert_eq!(clean_title(&garbled("로그인 오류 수정")), None);
        assert_eq!(
            clean_title(&format!("<title>{}</title>", garbled("결제 재시도"))),
            None
        );
        assert_eq!(clean_title("Café menu").as_deref(), Some("Café menu"));
    }

    #[test]
    fn the_whole_request_ends_before_the_sparkles_own_wait() {
        // `regenerate_session_title` waits 55 s in the GUI (`src/shared/rpc-client.ts`): the request, its last
        // model's stop included, ends before that, so a ✨ hears its real end and never a timeout.
        assert!(ASK_TIMEOUT < JOB_BUDGET);
        assert!(JOB_BUDGET + STOP_TIMEOUT < Duration::from_secs(55));
    }

    #[test]
    fn the_pref_is_on_unless_switched_off() {
        let dir = tempfile::tempdir().unwrap();
        assert!(enabled_in(dir.path()));
        std::fs::write(dir.path().join("prefs.json"), r#"{"autoTitle":false}"#).unwrap();
        assert!(!enabled_in(dir.path()));
    }
}

/// The title as a Provider CLI tab gets it: asked once after its first turn through the backend's own adapter, kept on
/// the handle the pool saves, never over a name the person typed, and cut from the message when no model answers.
#[cfg(test)]
mod lane_tests {
    use std::sync::Mutex as StdMutex;

    use serde_json::json;
    use tokio::sync::mpsc;

    use super::super::agent_lane::{AgentBackend, DispatchOutcome};
    use super::*;
    use crate::agent::{
        AgentAdapter, AgentCapabilities, AgentError, AgentSession, BoxFuture, DiscoverySource,
        InstalledBackend, ProviderCliKind, TurnFinishReason,
    };

    const CLI: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

    /// What the title model does with its one turn.
    #[derive(Clone, Copy)]
    enum Reply {
        Answer(&'static str),
        /// Never answers (offline, hung).
        Hang,
        /// Refuses to start (no credentials, not installed).
        FailStart,
    }

    /// A Provider CLI whose sessions answer one turn as told, recording how each was started.
    struct TitleCli {
        reply: Reply,
        starts: Arc<StdMutex<Vec<SessionSpec>>>,
        /// How many entries each session's folder held when it started.
        cwd_entries: Arc<StdMutex<Vec<usize>>>,
        prompts: Arc<StdMutex<Vec<String>>>,
        stopped: Arc<StdMutex<usize>>,
        tx: Arc<StdMutex<Option<mpsc::Sender<AgentEvent>>>>,
    }

    impl TitleCli {
        fn new(reply: Reply) -> Arc<Self> {
            Arc::new(Self {
                reply,
                starts: Arc::default(),
                cwd_entries: Arc::default(),
                prompts: Arc::default(),
                stopped: Arc::default(),
                tx: Arc::default(),
            })
        }
    }

    impl AgentAdapter for TitleCli {
        fn id(&self) -> BackendId {
            CLI
        }
        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities::direct_api()
        }
        fn detect_installed(&self) -> BoxFuture<'_, InstalledBackend> {
            Box::pin(async {
                InstalledBackend::available(CLI, DiscoverySource::EnvironmentCredentials)
            })
        }
        fn start(&self, spec: SessionSpec) -> BoxFuture<'_, Result<AgentSession, AgentError>> {
            Box::pin(async move {
                if matches!(self.reply, Reply::FailStart) {
                    return Err(AgentError::InvalidSpec {
                        message: "not signed in".into(),
                    });
                }
                let (tx, rx) = mpsc::channel(16);
                *self.tx.lock().unwrap() = Some(tx);
                let id = spec.session_id.clone();
                self.cwd_entries
                    .lock()
                    .unwrap()
                    .push(std::fs::read_dir(&spec.cwd).map_or(usize::MAX, Iterator::count));
                self.starts.lock().unwrap().push(spec);
                Ok(AgentSession::new(id, CLI, self.capabilities(), rx))
            })
        }
        fn send_turn<'a>(
            &'a self,
            _session: &'a AgentSession,
            input: TurnInput,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                self.prompts.lock().unwrap().push(input.prompt);
                let Reply::Answer(text) = self.reply else {
                    return Ok(());
                };
                let tx = self.tx.lock().unwrap().clone().unwrap();
                let handle = Box::new(ResumeHandle::new(CLI, "title-thread"));
                for event in [
                    AgentEvent::TurnStarted {
                        turn_id: None,
                        model: None,
                        resume_handle: Some(handle.clone()),
                    },
                    AgentEvent::TextDelta {
                        text: text.into(),
                        block_index: None,
                    },
                    AgentEvent::TurnFinished {
                        turn_id: None,
                        reason: TurnFinishReason::Completed,
                        resume_handle: Some(handle),
                    },
                ] {
                    let _ = tx.send(event).await;
                }
                Ok(())
            })
        }
        fn interrupt<'a>(
            &'a self,
            _session: &'a AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async { Ok(()) })
        }
        fn stop<'a>(
            &'a self,
            _session: &'a mut AgentSession,
        ) -> BoxFuture<'a, Result<(), AgentError>> {
            Box::pin(async move {
                *self.stopped.lock().unwrap() += 1;
                Ok(())
            })
        }
    }

    /// A Claude Code tab in a profile of its own (no orchestration roles), its first message sent.
    fn tab(cli: &Arc<TitleCli>, profile: &Path, first: &str) -> AgentBackend {
        let mut registry = AdapterRegistry::new();
        registry.register(Arc::clone(cli) as Arc<dyn AgentAdapter>);
        let mut backend = AgentBackend::new(
            CLI,
            Some("claude-haiku".into()),
            None,
            Some(ResumeHandle::new(CLI, "sess-1")),
        );
        backend.registry = Some(Arc::new(registry));
        backend.accounts_override = Some(Arc::new(crate::accounts::AccountRegistry::new(profile)));
        backend
            .transcript
            .record_user_message("sess-1", first, &[], Some(1), 1_000);
        backend
    }

    fn command(backend: &mut AgentBackend, raw: &str) -> Value {
        let (inbox, _rx) = mpsc::unbounded_channel();
        let mut reply = None;
        match backend
            .dispatch_command(raw, "tab-1", "/repo", 1, 1, 1_000, inbox, &mut reply)
            .expect("the command is answered")
        {
            DispatchOutcome::Immediate(response) => response,
            DispatchOutcome::Deferred => panic!("{raw} answers at once"),
        }
    }

    #[tokio::test]
    async fn a_provider_cli_session_is_named_once_after_its_first_turn_and_keeps_the_name() {
        // The journal names the session through `momo_agent::hooks::catalog_prompt_title`, which this crate answers
        // only once its hooks are installed (as `lib.rs` does in the app); a test run alone or in a shard has not.
        crate::agent_hooks::install();
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("\"로그인 오류 수정\"\n"));
        let first = "로그인 비밀번호 에러 메시지 버그 수정해줘";
        let mut backend = tab(&cli, profile.path(), first);

        let job = backend
            .title_job(false)
            .expect("an untitled session asks once");
        assert!(
            backend.title_job(false).is_none(),
            "no second request beside the running one"
        );
        let epoch = job.epoch;
        let title = job.run().await;
        // Complete the title job against a real first-turn journal in this isolated profile.
        let journal_dir = profile.path().join("agent-journals");
        let store = Arc::new(crate::agent::journal::JournalStore::new(&journal_dir));
        let handle = backend.resume_handle.as_ref().unwrap();
        let id = handle.journal_id().unwrap();
        let mut journal = crate::agent::journal::CliTranscriptJournal::new(
            CLI,
            profile.path().into(),
            None,
            Some(store.clone()),
            Some(&handle.native_id),
        );
        journal.record_user(first, &[], None, Some(1)).unwrap();
        assert_eq!(
            store.header(&id).unwrap().unwrap().display_title().unwrap(),
            &catalog_prompt_title(first).unwrap()
        );
        let mut registry = AdapterRegistry::with_local_tools_in(journal_dir);
        registry.register(Arc::clone(&cli) as Arc<dyn AgentAdapter>);
        backend.registry = Some(Arc::new(registry));
        assert_eq!(
            backend.finish_title(epoch, false, title),
            Ok("로그인 오류 수정".to_owned())
        );

        assert_eq!(
            store.header(&id).unwrap().unwrap().display_title().unwrap(),
            "로그인 오류 수정"
        );

        // The title model ran in a throwaway, read-only, tool-less session that keeps nothing, in a fresh empty folder
        // of its own outside the tab's (gone now), on the tab's own model, with the first message in its one prompt;
        // the session was stopped.
        let starts = cli.starts.lock().unwrap();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].approval_mode, ApprovalMode::ReadOnly);
        assert!(!starts[0].allow_session_grants);
        assert!(starts[0].ephemeral);
        assert!(starts[0].disable_tools);
        assert_ne!(starts[0].cwd, Path::new("/repo"));
        assert_ne!(
            starts[0].cwd,
            std::env::temp_dir(),
            "never the temp folder itself"
        );
        assert_eq!(cli.cwd_entries.lock().unwrap()[0], 0, "an empty folder");
        assert!(!starts[0].cwd.exists(), "the folder goes with the request");
        assert_eq!(starts[0].model.as_deref(), Some("claude-haiku"));
        assert!(
            starts[0].resume.is_none(),
            "never the tab's own conversation"
        );
        assert!(
            cli.prompts.lock().unwrap()[0].contains("로그인 비밀번호 에러 메시지 버그 수정해줘")
        );
        assert_eq!(*cli.stopped.lock().unwrap(), 1);
        drop(starts);

        // Saved on the handle the pool keeps, reported by get_state, and never asked again.
        let saved = backend.take_changed_handle().expect("the pool saves it");
        assert_eq!(saved.metadata[TITLE_KEY], "로그인 오류 수정");
        assert_eq!(saved.metadata[TITLE_SOURCE_KEY], "auto");
        let state = command(&mut backend, r#"{"type":"get_state","id":"s"}"#);
        assert_eq!(state["data"]["sessionName"], "로그인 오류 수정");
        assert!(backend.title_job(false).is_none(), "named once");

        // A later handle from the backend (the next turn's) keeps it.
        let next = backend.adopt_handle(ResumeHandle::new(CLI, "sess-1"));
        assert_eq!(next.metadata[TITLE_KEY], "로그인 오류 수정");

        // After a restart the saved handle brings it back, and nothing asks again.
        let mut reopened = AgentBackend::new(CLI, None, None, Some(saved));
        reopened.accounts_override = Some(Arc::new(crate::accounts::AccountRegistry::new(
            profile.path(),
        )));
        assert_eq!(reopened.title(), Some("로그인 오류 수정"));
        assert!(reopened.title_job(false).is_none());
    }

    #[tokio::test]
    async fn a_name_the_person_typed_is_never_replaced() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("Empty CSV export"));
        let mut backend = tab(
            &cli,
            profile.path(),
            "CSV export is empty when filters are on",
        );
        let job = backend.title_job(false).unwrap();
        let epoch = job.epoch;

        // The person renames while the request runs.
        let answer = command(
            &mut backend,
            r#"{"type":"set_session_name","id":"r","name":"  My CSV bug  "}"#,
        );
        assert_eq!(answer["success"], true);
        assert_eq!(backend.title(), Some("My CSV bug"));
        let saved = backend
            .take_changed_handle()
            .expect("the typed name is saved");
        assert_eq!(saved.metadata[TITLE_SOURCE_KEY], "user");

        let title = job.run().await;
        assert_eq!(title, None, "the rename called the request off");
        assert!(cli.starts.lock().unwrap().is_empty(), "no model was asked");
        assert_eq!(backend.finish_title(epoch, false, title), Err("superseded"));
        assert_eq!(backend.title(), Some("My CSV bug"));
        assert!(
            backend.title_job(false).is_none(),
            "a typed name is never asked over"
        );

        // Reopened from its handle, the typed name stays typed.
        let mut reopened = AgentBackend::new(CLI, None, None, Some(saved));
        reopened.accounts_override = Some(Arc::new(crate::accounts::AccountRegistry::new(
            profile.path(),
        )));
        assert!(reopened.title_job(false).is_none());

        // An empty name is refused.
        let (inbox, _rx) = mpsc::unbounded_channel();
        let refused = backend
            .dispatch_command(
                r#"{"type":"set_session_name","name":"   "}"#,
                "tab-1",
                "/repo",
                2,
                1,
                1_000,
                inbox,
                &mut None,
            )
            .expect_err("an empty name is refused");
        assert_eq!(refused.code, "session_name_empty");
    }

    #[tokio::test]
    async fn sparkle_names_again_and_a_new_session_drops_the_old_answer() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("결제 재시도"));
        let mut backend = tab(&cli, profile.path(), "결제 API 재시도 로직 고쳐줘");
        command(
            &mut backend,
            r#"{"type":"set_session_name","name":"내 이름"}"#,
        );
        assert!(backend.title_job(false).is_none());

        // ✨ asks even over a typed name, and its answer is the automatic title.
        let job = backend.title_job(true).expect("✨ always asks");
        let (epoch, force) = (job.epoch, job.force);
        let title = job.run().await;
        assert_eq!(
            backend.finish_title(epoch, force, title),
            Ok("결제 재시도".into())
        );
        assert_eq!(
            backend.take_changed_handle().unwrap().metadata[TITLE_SOURCE_KEY],
            "auto"
        );

        // A request for the old conversation that ends after ⌘N names nothing.
        let job = backend.title_job(true).unwrap();
        let epoch = job.epoch;
        backend.begin_new_session().unwrap();
        assert_eq!(backend.title(), None);
        assert_eq!(
            backend.finish_title(epoch, true, Some("stale".into())),
            Err("superseded")
        );
        assert_eq!(backend.title(), None);
    }

    #[tokio::test]
    async fn no_model_answer_falls_back_to_the_first_message_and_a_switched_off_pref_asks_nothing()
    {
        let profile = tempfile::tempdir().unwrap();
        for reply in [Reply::Hang, Reply::FailStart, Reply::Answer("   \n")] {
            let cli = TitleCli::new(reply);
            let mut backend = tab(&cli, profile.path(), "Add dark mode to the settings page");
            let mut job = backend.title_job(false).unwrap();
            job.timeout = Duration::from_millis(50);
            let epoch = job.epoch;
            let title = job.run().await;
            assert_eq!(
                backend.finish_title(epoch, false, title),
                Ok("Add dark mode".into())
            );
            if !matches!(reply, Reply::FailStart) {
                assert_eq!(
                    *cli.stopped.lock().unwrap(),
                    1,
                    "the throwaway session is stopped"
                );
            }
        }

        // A message with no words gets no title, and the next turn may try again.
        let cli = TitleCli::new(Reply::Answer("x"));
        let mut backend = tab(&cli, profile.path(), "   ");
        assert!(backend.title_job(false).is_none());

        std::fs::write(
            profile.path().join("prefs.json"),
            json!({"autoTitle": false}).to_string(),
        )
        .unwrap();
        let mut backend = tab(&cli, profile.path(), "Add dark mode");
        assert!(
            backend.title_job(false).is_none(),
            "Settings › Session titles off"
        );
        assert!(backend.title_job(true).is_some(), "✨ still works");
    }

    #[test]
    fn the_fast_helper_role_is_asked_before_the_tabs_own_model() {
        let profile = tempfile::tempdir().unwrap();
        let accounts = crate::accounts::AccountRegistry::new(profile.path());
        let helper = accounts
            .add_api(crate::accounts::AddApiRequest {
                backend: BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
                label: "Helper".into(),
                api_key: "test-only".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        let config = crate::accounts::OrchestrationConfig {
            fast_helper: Some(crate::accounts::AccountModelRef {
                account_id: helper.id.clone(),
                model_id: "claude-haiku-4-5".into(),
                sub_provider: None,
                speed: crate::agent::speed::SpeedMode::default(),
                effort: None,
            }),
            ..Default::default()
        };
        assert!(accounts.orchestration_update(config).ok, "the role saves");
        let cli = TitleCli::new(Reply::Answer("x"));
        let mut backend = tab(&cli, profile.path(), "hello there");
        let job = backend.title_job(false).unwrap();
        let order: Vec<(BackendId, Option<String>)> = job
            .targets
            .iter()
            .map(|t| (t.backend, t.model.clone()))
            .collect();
        assert_eq!(
            order,
            vec![
                (helper.backend, Some("claude-haiku-4-5".into())),
                (CLI, Some("claude-haiku".into())),
            ]
        );
    }

    /// ⌘N: the new conversation is named from its own first message only, and nothing of the old one (its history,
    /// its first message) reaches the new session or its title model.
    #[tokio::test]
    async fn a_new_session_is_named_from_its_own_first_message_only() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("로그인 오류"));
        let mut backend = tab(&cli, profile.path(), "CSV 내보내기");
        backend.begin_new_session().unwrap();
        assert!(
            backend
                .build_spec("tab-1", "/repo")
                .initial_history
                .is_empty(),
            "the old conversation is not handed to the new session"
        );
        assert!(
            backend.title_job(false).is_none(),
            "no message of the new conversation yet"
        );
        backend
            .transcript
            .record_user_message("sess-2", "로그인 오류", &[], Some(2), 2_000);
        let said = backend.transcript.extract_history_messages();
        assert_eq!(said.len(), 1);
        assert_eq!(said[0].content, "로그인 오류");
        let job = backend.title_job(false).unwrap();
        assert_eq!(job.input, "로그인 오류");
        let epoch = job.epoch;
        let title = job.run().await;
        let prompts = cli.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("로그인 오류") && !prompts[0].contains("CSV 내보내기"));
        assert_eq!(
            backend.finish_title(epoch, false, title),
            Ok("로그인 오류".into())
        );
    }

    /// A folder for the throwaway session that cannot be made skips that model; nothing ever runs in the temp folder
    /// itself, and the first message still names the session.
    #[tokio::test]
    async fn no_scratch_folder_means_no_model_is_asked() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("Empty CSV export"));
        let mut backend = tab(&cli, profile.path(), "Add dark mode to the settings page");
        let mut job = backend.title_job(false).unwrap();
        let blocked = profile.path().join("not-a-folder");
        std::fs::write(&blocked, "x").unwrap();
        job.scratch_root = blocked;
        let epoch = job.epoch;
        let title = job.run().await;
        assert!(cli.starts.lock().unwrap().is_empty());
        assert_eq!(
            backend.finish_title(epoch, false, title),
            Ok("Add dark mode".into())
        );
    }

    /// A title model that answers in mojibake is no title: the first message names the session.
    #[tokio::test]
    async fn a_garbled_answer_falls_back_to_the_first_message() {
        let profile = tempfile::tempdir().unwrap();
        let answer: &'static str =
            Box::leak(super::tests::garbled("로그인 오류 수정").into_boxed_str());
        let cli = TitleCli::new(Reply::Answer(answer));
        let mut backend = tab(
            &cli,
            profile.path(),
            "로그인 비밀번호 에러 메시지 버그 수정해줘",
        );
        let job = backend.title_job(false).unwrap();
        let epoch = job.epoch;
        let title = job.run().await;
        assert_eq!(
            backend.finish_title(epoch, false, title),
            Ok("로그인 비밀번호 에러".into())
        );
    }

    /// Runs `job` off the test, as the lane does.
    fn spawn(job: TitleJob) -> tokio::task::JoinHandle<Option<String>> {
        tokio::spawn(job.run())
    }

    async fn until_started(cli: &TitleCli, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while cli.starts.lock().unwrap().len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the title model started");
    }

    async fn ended(running: tokio::task::JoinHandle<Option<String>>) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(5), running)
            .await
            .expect("the request stops at once")
            .unwrap()
    }

    /// A title request still waiting on its model is called off, its throwaway session stopped at once, by a typed
    /// name, by ⌘N, by a newer ✨ and by the tab's close; nothing is applied.
    #[tokio::test]
    async fn a_running_request_is_called_off_by_a_rename_a_new_session_a_newer_sparkle_and_the_close()
     {
        let profile = tempfile::tempdir().unwrap();
        for how in ["rename", "new session", "sparkle", "close"] {
            let cli = TitleCli::new(Reply::Hang);
            let mut backend = tab(&cli, profile.path(), "Add dark mode to the settings page");
            let job = backend.title_job(false).unwrap();
            let epoch = job.epoch;
            let running = spawn(job);
            until_started(&cli, 1).await;
            match how {
                "rename" => {
                    command(&mut backend, r#"{"type":"set_session_name","name":"Mine"}"#);
                }
                "new session" => backend.begin_new_session().unwrap(),
                "sparkle" => {
                    let newer = backend.title_job(true).expect("✨ asks again");
                    assert_ne!(newer.epoch, epoch);
                }
                _ => backend.cancel_title(),
            }
            assert_eq!(ended(running).await, None, "{how}");
            assert_eq!(
                *cli.stopped.lock().unwrap(),
                1,
                "{how}: its session stopped"
            );
            assert_eq!(
                backend.finish_title(epoch, false, Some("late".into())),
                Err("superseded"),
                "{how}"
            );
            assert_ne!(backend.title(), Some("late"), "{how}");
        }

        // The tab's lane going away (its backend dropped) calls it off too.
        let cli = TitleCli::new(Reply::Hang);
        let mut backend = tab(&cli, profile.path(), "Add dark mode");
        let running = spawn(backend.title_job(false).unwrap());
        until_started(&cli, 1).await;
        drop(backend);
        assert_eq!(ended(running).await, None);
        assert_eq!(*cli.stopped.lock().unwrap(), 1);
    }

    /// Settings › Session titles switched off while an automatic request waits on its first model: the second model
    /// is never asked and nothing is applied, not even the fallback. ✨ asks whatever the switch says.
    #[tokio::test]
    async fn switching_titles_off_mid_request_asks_no_other_model_and_applies_nothing() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Hang);
        let mut backend = tab(&cli, profile.path(), "Add dark mode to the settings page");
        let mut job = backend.title_job(false).unwrap();
        let mut second = job.targets[0].clone();
        second.model = Some("claude-other".into());
        job.targets.push(second);
        job.timeout = Duration::from_millis(300);
        let epoch = job.epoch;
        let running = spawn(job);
        until_started(&cli, 1).await;
        std::fs::write(
            profile.path().join("prefs.json"),
            json!({"autoTitle": false}).to_string(),
        )
        .unwrap();
        assert_eq!(ended(running).await, None);
        assert_eq!(cli.starts.lock().unwrap().len(), 1, "no second model");
        assert_eq!(
            backend.finish_title(epoch, false, Some("Add dark mode".into())),
            Err("disabled")
        );
        assert_eq!(backend.title(), None);

        let job = backend.title_job(true).expect("✨ still asks");
        let epoch = job.epoch;
        assert_eq!(
            backend.finish_title(epoch, true, Some("Dark mode".into())),
            Ok("Dark mode".into())
        );
    }

    /// Every model waits [`ASK_TIMEOUT`] at most and the whole request [`JOB_BUDGET`]: the last model gets what is left.
    #[tokio::test(start_paused = true)]
    async fn the_whole_request_keeps_to_its_budget() {
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Hang);
        let mut backend = tab(&cli, profile.path(), "Add dark mode to the settings page");
        let mut job = backend.title_job(false).unwrap();
        let mut second = job.targets[0].clone();
        second.model = Some("claude-other".into());
        job.targets.push(second);
        job.timeout = Duration::from_millis(300);
        job.budget = Duration::from_millis(450);
        let running = job.run();
        tokio::pin!(running);
        for (step, expected) in [(0, 1), (299, 1), (1, 2), (149, 2)] {
            tokio::time::advance(Duration::from_millis(step)).await;
            tokio::task::yield_now().await;
            assert!(
                std::future::poll_fn(|cx| std::task::Poll::Ready(
                    running.as_mut().poll(cx).is_pending()
                ))
                .await
            );
            assert_eq!(cli.starts.lock().unwrap().len(), expected);
        }
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        let result =
            std::future::poll_fn(|cx| std::task::Poll::Ready(running.as_mut().poll(cx))).await;
        assert_eq!(
            result,
            std::task::Poll::Ready(Some("Add dark mode".to_owned()))
        );
    }

    /// A name typed before the backend gave the session a handle comes back from the saved layout: the first turn asks
    /// for no automatic title, and the session's first handle carries the name.
    #[test]
    fn a_name_saved_without_a_handle_is_kept_and_rides_the_first_handle() {
        let profile = tempfile::tempdir().unwrap();
        let mut backend = AgentBackend::new(CLI, Some("claude-haiku".into()), None, None)
            .with_saved_title(Some("내 이름".into()), Some("user"));
        backend.accounts_override = Some(Arc::new(crate::accounts::AccountRegistry::new(
            profile.path(),
        )));
        backend.transcript.record_user_message(
            "sess-1",
            "CSV export is empty",
            &[],
            Some(1),
            1_000,
        );
        assert_eq!(backend.title(), Some("내 이름"));
        assert!(backend.title_job(false).is_none(), "never named over");
        let first = backend.adopt_handle(ResumeHandle::new(CLI, "sess-1"));
        assert_eq!(first.metadata[TITLE_KEY], "내 이름");
        assert_eq!(first.metadata[TITLE_SOURCE_KEY], "user");

        // A title on the handle wins over the layout's.
        let mut handle = ResumeHandle::new(CLI, "sess-1");
        SessionTitle::stamp(
            Some(&SessionTitle {
                text: "Handle".into(),
                source: TitleSource::Auto,
            }),
            &mut handle,
        );
        let backend = AgentBackend::new(CLI, None, None, Some(handle))
            .with_saved_title(Some("Layout".into()), Some("user"));
        assert_eq!(backend.title(), Some("Handle"));
    }

    /// An OMP account picked as the `fastHelper` is asked first, through its own throwaway `omp`, never skipped for
    /// the tab's account.
    #[test]
    fn an_omp_fast_helper_is_asked_first() {
        let profile = tempfile::tempdir().unwrap();
        let accounts = crate::accounts::AccountRegistry::new(profile.path());
        let helper = accounts
            .add_omp(crate::accounts::AddOmpRequest {
                label: "OMP".into(),
                mode: crate::accounts::OmpAddMode::ExistingHost,
            })
            .account
            .unwrap();
        let model = helper.cached_models[0].id.clone();
        let config = crate::accounts::OrchestrationConfig {
            fast_helper: Some(crate::accounts::AccountModelRef {
                account_id: helper.id.clone(),
                model_id: model.clone(),
                sub_provider: None,
                speed: crate::agent::speed::SpeedMode::default(),
                effort: None,
            }),
            ..Default::default()
        };
        assert!(accounts.orchestration_update(config).ok, "the role saves");
        let cli = TitleCli::new(Reply::Answer("x"));
        let mut backend = tab(&cli, profile.path(), "hello there");
        let job = backend.title_job(false).unwrap();
        let order: Vec<(BackendId, Option<String>)> = job
            .targets
            .iter()
            .map(|t| (t.backend, t.model.clone()))
            .collect();
        assert_eq!(
            order,
            vec![
                (BackendId::Omp, Some(model)),
                (CLI, Some("claude-haiku".into())),
            ]
        );
        let spec = job.targets[0].spec(Path::new("/tmp/x"));
        assert!(spec.ephemeral && spec.disable_tools);
    }
}
