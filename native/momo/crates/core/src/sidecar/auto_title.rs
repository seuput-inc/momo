//! Automatic session titles for tabs on another backend (Provider CLI, Direct API).
//!
//! An OMP tab is named inside its omp by the gui-bridge (`resources/gui-bridge/modes/auto-title*`, stock's
//! `generateTitle`). A tab on another backend runs no omp and no bridge, so it was never named: its strip and sidebar
//! row stayed "New session #N" and the ✨ button and a rename were refused as OMP-only commands. This is that feature
//! for those tabs, in the core, with the bridge's limits and examples (`auto-title-core.ts` `titleLanguageLine`,
//! `titleFits`, `conciseTitle`): a copy, because neither omp nor the bridge runs for these tabs.
//!
//! - **Who asks**: the `fastHelper` orchestration role (omp's `smol` slot holds the same pick), then the tab's own
//!   account and model, each once, through its own adapter in a throwaway session: read-only, in a scratch folder
//!   outside every project, its journal removed afterwards. Nothing usable within [`ASK_TIMEOUT`] (offline, no
//!   credentials, a refusal) → a title cut from the first message itself ([`heuristic_title`]). Never a toast.
//! - **Who owns it**: the title and its source ride the resume handle (`metadata.sessionTitle`,
//!   `metadata.sessionTitleSource`), which the pool saves with the tab, so the name survives a restart, a sleep and a
//!   reopen. A name the person typed (`set_session_name`) is never replaced, and a named session is not named again;
//!   only ✨ (`regenerate_session_title`) asks for a fresh automatic one.
//! - **When**: after the first turn of an untitled session started, in the background, while the prefs' `autoTitle`
//!   (Settings › Agent behavior › Session titles, default on) allows it. The chat stream never waits for it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::agent::{
    AdapterRegistry, AgentEvent, ApprovalMode, BackendId, BackendKind, DirectApiConfig,
    ResumeHandle, SessionSpec, TurnInput,
};

/// The handle's metadata key holding the session's title.
pub(super) const TITLE_KEY: &str = "sessionTitle";
/// The handle's metadata key saying who set it ([`TitleSource`]).
pub(super) const TITLE_SOURCE_KEY: &str = "sessionTitleSource";
/// The prefs switch the bridge reads too (`AUTO_TITLE_PREF`, `auto-title-contracts.ts`); absent = on.
pub(super) const AUTO_TITLE_PREF: &str = "autoTitle";

/// How long one title model may take, from its start to its answer.
pub(super) const ASK_TIMEOUT: Duration = Duration::from_secs(60);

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
    fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::User => "user",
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
        if text.is_empty() {
            return None;
        }
        let source = match handle.metadata.get(TITLE_SOURCE_KEY).map(String::as_str) {
            Some("auto") => TitleSource::Auto,
            // A title of unknown origin is treated as the person's: never overwritten.
            _ => TitleSource::User,
        };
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

/// The frame every window, the pool and a paired computer learn a tab's title from (as omp's own rename sends it).
pub(super) fn title_frame(title: Option<&str>) -> Value {
    json!({ "type": "session_info_update", "title": title })
}

/// Whether this profile's prefs allow automatic titles (`autoTitle`, default on).
pub(super) fn enabled_in(user_data: &Path) -> bool {
    let file = user_data.join("prefs.json");
    !matches!(
        crate::prefs::get(&file.to_string_lossy(), AUTO_TITLE_PREF),
        Ok(Some(Value::Bool(false)))
    )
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
    let text = crate::agentctl::service::wrap::agent_task_title(message)
        .map(|task| task.trim_end_matches('…').to_owned())
        .unwrap_or_else(|| message.to_owned());
    let text = text.trim();
    if text.is_empty() {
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
/// None for an answer with no title in it.
pub(super) fn clean_title(answer: &str) -> Option<String> {
    let inner = match (answer.find("<title>"), answer.find("</title>")) {
        (Some(start), Some(end)) if end > start => &answer[start + "<title>".len()..end],
        _ => answer,
    };
    let line = inner.lines().find(|line| !noise_line(line))?;
    let text = plain(line);
    if !is_word(&text) {
        return None;
    }
    Some(concise_title(&text))
}

/// A title cut from the first message itself, for when no model answers: its first meaningful line, plain, from the
/// start up to the words and characters a title may have (never an ellipsis; a first word past the cap is cut).
pub(super) fn heuristic_title(input: &str) -> Option<String> {
    let line = input.lines().find(|line| !noise_line(line))?;
    let text = plain(line);
    if !is_word(&text) {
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
        let mut spec = SessionSpec::new(format!("momo-title-{}", now_ms()), cwd);
        spec.backend = Some(self.backend);
        spec.account_id.clone_from(&self.account_id);
        spec.model.clone_from(&self.model);
        spec.sub_provider.clone_from(&self.sub_provider);
        spec.isolated_env.clone_from(&self.isolated_env);
        spec.api_config.clone_from(&self.api_config);
        // A title needs no tool: reads only, and no grant outlives the throwaway session.
        spec.approval_mode = ApprovalMode::ReadOnly;
        spec.allow_session_grants = false;
        spec
    }
}

/// `targets` without an OMP target (no adapter of its own answers here) or a repeat.
pub(super) fn usable_targets(targets: Vec<TitleTarget>) -> Vec<TitleTarget> {
    let mut out: Vec<TitleTarget> = Vec::new();
    for target in targets {
        if target.backend.kind() == BackendKind::Omp || out.iter().any(|t| t.same_as(&target)) {
            continue;
        }
        out.push(target);
    }
    out
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis())
}

/// The folder throwaway title sessions run in: outside every project, so a CLI's own history of them lands nowhere
/// the person works.
fn scratch_dir() -> PathBuf {
    let dir = std::env::temp_dir().join("momo-session-titles");
    if std::fs::create_dir_all(&dir).is_ok() {
        dir
    } else {
        std::env::temp_dir()
    }
}

/// One title request, started by the lane and run off it.
pub(super) struct TitleJob {
    /// The session it names ([`super::agent_lane::AgentBackend`]'s title epoch): a new session drops the answer.
    pub epoch: u64,
    pub input: String,
    pub targets: Vec<TitleTarget>,
    pub registry: Arc<AdapterRegistry>,
    pub timeout: Duration,
    /// ✨: replaces an automatic title, and a title the person typed.
    pub force: bool,
}

impl TitleJob {
    /// The title: the first target's usable answer, else one cut from the message. None only for a message with no
    /// words at all.
    pub(super) async fn run(self) -> Option<String> {
        let prompt = title_prompt(&self.input);
        let cwd = scratch_dir();
        for target in &self.targets {
            if let Ok(answer) = ask(&self.registry, target, &prompt, &cwd, self.timeout).await
                && let Some(title) = clean_title(&answer)
            {
                return Some(title);
            }
        }
        heuristic_title(&self.input)
    }
}

/// Asks `target` for `prompt` in a throwaway session and returns what it wrote. The session is stopped and its journal
/// removed whatever happened.
async fn ask(
    registry: &AdapterRegistry,
    target: &TitleTarget,
    prompt: &str,
    cwd: &Path,
    timeout: Duration,
) -> Result<String, String> {
    let adapter = registry
        .get(target.backend)
        .ok_or_else(|| format!("backend `{}` is not registered", target.backend))?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut spec = target.spec(cwd);
    crate::agent::backends::detect::with_login_shell_path(&mut spec.env).await;
    let mut session = tokio::time::timeout_at(deadline, adapter.start(spec))
        .await
        .map_err(|_| "the title model did not start in time".to_owned())?
        .map_err(|error| error.to_string())?;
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
    let answer = tokio::time::timeout_at(deadline, answer)
        .await
        .unwrap_or_else(|_| Err("the title model did not answer in time".to_owned()));
    if let Some(handle) = session.resume_handle() {
        native = Some(handle.native_id.clone());
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), adapter.stop(&mut session)).await;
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
        prompts: Arc<StdMutex<Vec<String>>>,
        stopped: Arc<StdMutex<usize>>,
        tx: Arc<StdMutex<Option<mpsc::Sender<AgentEvent>>>>,
    }

    impl TitleCli {
        fn new(reply: Reply) -> Arc<Self> {
            Arc::new(Self {
                reply,
                starts: Arc::default(),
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
        let profile = tempfile::tempdir().unwrap();
        let cli = TitleCli::new(Reply::Answer("\"로그인 오류 수정\"\n"));
        let mut backend = tab(
            &cli,
            profile.path(),
            "로그인 비밀번호 에러 메시지 버그 수정해줘",
        );

        let job = backend
            .title_job(false)
            .expect("an untitled session asks once");
        assert!(
            backend.title_job(false).is_none(),
            "no second request beside the running one"
        );
        let epoch = job.epoch;
        let title = job.run().await;
        assert_eq!(
            backend.finish_title(epoch, false, title),
            Ok("로그인 오류 수정".to_owned())
        );

        // The title model ran in a throwaway, read-only session outside the tab's folder, on the tab's own model,
        // with the first message in its one prompt; the session was stopped.
        let starts = cli.starts.lock().unwrap();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0].approval_mode, ApprovalMode::ReadOnly);
        assert!(!starts[0].allow_session_grants);
        assert_ne!(starts[0].cwd, Path::new("/repo"));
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
}
