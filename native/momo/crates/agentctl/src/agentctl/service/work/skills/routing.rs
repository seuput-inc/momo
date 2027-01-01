//! Momo routes its skills into every local backend. Revision-specific outcomes
//! break close ties between matching procedures.
use super::super::{capabilities, cut, len16};
use super::{
    AgentControl, ControlTab, Scope,
    attribution::{Exposure, session_id},
    bot_files,
    hub::Target,
    names,
};
use crate::relock::Relock;
use capabilities::{Capability, CapabilityKind, CapabilityStatus, Frequencies};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    fmt::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::SystemTime,
};

const BUILTINS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/topics.rs"));
// Journals written before single-skill disclosure may still contain three names.
const LEGACY_MAX: usize = 3;
const PROCEDURE: usize = 1200;

pub(super) struct Document<'a> {
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) tags: String,
    paths: String,
    pub(super) body: &'a str,
    pub(super) manual: bool,
}

impl<'a> Document<'a> {
    pub(super) fn parse(text: &'a str) -> Self {
        let mut doc = Self {
            name: None,
            description: None,
            tags: String::new(),
            paths: String::new(),
            body: text.trim(),
            manual: false,
        };
        if let Some((first, rest)) = text.split_once('\n')
            && first.trim() == "---"
        {
            let mut list: Option<&mut String> = None;
            let mut block_description = false;
            let mut offset = first.len() + 1;
            for line in rest.split_inclusive('\n') {
                offset += line.len();
                if line.trim() == "---" {
                    doc.body = text[offset..].trim();
                    break;
                }
                if block_description && line.starts_with(char::is_whitespace) {
                    if let Some(description) = &mut doc.description {
                        if !description.is_empty() {
                            description.push(' ');
                        }
                        description.push_str(line.trim());
                    }
                    continue;
                }
                block_description = false;
                if let Some(values) = list.as_mut()
                    && let Some(item) = line.trim_start().strip_prefix("- ")
                {
                    let _ = write!(values, " {item}");
                    continue;
                }
                list = None;
                if let Some((field, value)) = line.split_once(':') {
                    let value = value.trim();
                    match field.trim() {
                        "name" => doc.name = Some(value.trim_matches(['\'', '"']).to_owned()),
                        "description" if matches!(value, ">" | ">-" | ">+" | "|" | "|-" | "|+") => {
                            block_description = true;
                            doc.description = Some(String::new());
                        }
                        "description" => {
                            doc.description = Some(
                                serde_json::from_str::<String>(value)
                                    .unwrap_or_else(|_| value.trim_matches('\'').to_owned()),
                            )
                        }
                        field @ ("tags" | "category" | "paths" | "globs" | "keywords") => {
                            let values = if matches!(field, "tags" | "category" | "keywords") {
                                &mut doc.tags
                            } else {
                                &mut doc.paths
                            };
                            if value.is_empty() {
                                list = Some(values);
                            } else {
                                let _ = write!(values, " {value}");
                            }
                        }
                        "disable-model-invocation" | "hidden" => {
                            // A YAML comment starts after whitespace, outside the plain scalar.
                            let flag = value
                                .split_once('#')
                                .filter(|(before, _)| before.ends_with(char::is_whitespace))
                                .map_or(value, |(before, _)| before.trim_end());
                            doc.manual |=
                                flag.trim_matches(['\'', '"']).eq_ignore_ascii_case("true");
                        }
                        _ => (),
                    }
                }
            }
        }
        doc
    }
}

// key_words applies the same light stemming to the skill and the task.
// Infrastructure vocabulary can explain a match but cannot establish one.
fn words(text: &str) -> BTreeSet<String> {
    let mut words = capabilities::terms(text);
    words.retain(|word| {
        (word.len() > 2 || matches!(word.as_str(), "ci" | "ui" | "qa" | "db" | "ux"))
            && !matches!(
                word.as_str(),
                "momo"
                    | "use"
                    | "check"
                    | "test"
                    | "file"
                    | "src"
                    | "change"
                    | "chang"
                    | "run"
                    | "work"
                    | "user"
                    | "project"
                    | "verify"
                    | "native"
                    | "crate"
                    | "session"
                    | "tab"
                    | "core"
                    | "agent"
                    | "window"
                    | "report"
                    | "turn"
                    | "host"
                    | "worker"
                    | "fix"
                    | "bug"
                    | "open"
                    | "close"
                    | "request"
                    | "task"
                    | "수정"
                    | "작업"
            )
    });
    words
}

fn paths(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && !"/-_.".contains(c))
        .map(|part| part.trim_matches('.').trim_start_matches('/'))
        .map(capabilities::identifier)
        .filter(|part| part.contains('/') && part.len() >= 6)
}

fn path_match(a: &str, b: &str) -> bool {
    let suffix =
        |long: &str, short: &str| long.strip_suffix(short).is_some_and(|s| s.ends_with('/'));
    a == b || suffix(a, b) || suffix(b, a) || (b.ends_with('/') && a.starts_with(b))
}

// A word in prose, a path or a filename may also be a pack skill (wizard,
// research, ecc). Preserve internal punctuation and leading dots in paths.
fn pack_invocations(focus: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    // Only a leading command is an invocation. Elsewhere /wizard can be an HTTP route.
    if let Some(name) = focus
        .split_whitespace()
        .next()
        .and_then(|s| s.strip_prefix('/'))
    {
        names.insert(name.to_owned());
    }
    let mut previous = ("", "");
    for token in focus
        .split_whitespace()
        .map(|word| {
            word.trim_matches(['`', '*', '"', '\'', '(', ')', '[', ']', ',', '!', '?', ':'])
                .trim_end_matches('.')
        })
        .filter(|token| *token != "the")
    {
        let name = token
            .strip_prefix('$')
            .or_else(|| token.strip_prefix("skill://"))
            .or_else(|| match (previous.0, previous.1, token) {
                (verb, "skill", name) | (verb, name, "skill")
                    if matches!(verb, "use" | "invoke" | "apply" | "run" | "load" | "read") =>
                {
                    Some(name)
                }
                (name, "스킬" | "스킬을" | "스킬로", action)
                    if ["사용", "실행", "적용", "호출", "써", "읽"]
                        .iter()
                        .any(|v| action.starts_with(v)) =>
                {
                    Some(name)
                }
                _ => None,
            });
        if let Some(name) = name {
            names.insert(capabilities::identifier(name).to_owned());
        }
        previous = (previous.1, token);
    }
    names
}

struct Intent {
    focus: String,
    invocations: BTreeSet<String>,
    verification: bool,
    words: BTreeSet<String>,
    paths: BTreeSet<String>,
}

impl Intent {
    fn new(text: &str) -> Self {
        // A worker brief often ends with long test inventories and constraints.
        // Retain file references beyond the lead, never score the tail as prose.
        let text = capabilities::request_body(text).to_lowercase();
        let lead = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("<momo-"))
            .take(3);
        let mut focus: String = lead
            .flat_map(|line| line.chars().chain([' ']))
            .take(384)
            .collect();
        for token in text
            .split_whitespace()
            .map(|s| s.trim_matches(['`', '*', ',', '.']))
        {
            if (token.starts_with('$') || token.starts_with("skill://")) && token.len() < 80 {
                let _ = write!(focus, " {token}");
            }
        }
        let verification = focus.split(|c: char| !c.is_alphanumeric()).any(|w| {
            matches!(w, "verify" | "verification" | "tla" | "tlc" | "formal")
                || w.starts_with("검증")
        }) || focus.contains("state machine")
            || focus.contains("상태 머신");
        Self {
            verification,
            invocations: pack_invocations(&focus),
            words: words(&focus),
            paths: paths(&text.replace('\\', "/")).map(str::to_owned).collect(),
            focus,
        }
    }

    fn has(&self, key: &str) -> bool {
        self.words.contains(key)
            || (!key.is_ascii() && key.chars().count() >= 2 && self.focus.contains(key))
    }

    fn score(&self, name: &str, hint: &Hint, freq: &Frequencies<'_>) -> usize {
        if hint.manual {
            return 0;
        }
        if hint.named_only {
            return if self.invocations.contains(name) {
                10000
            } else {
                0
            };
        }
        if (name != "momo" || self.focus.contains("skill://momo") || self.focus.contains("$momo"))
            && self
                .focus
                .split(|c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_'))
                .any(|word| capabilities::identifier(word) == name)
        {
            return 10000;
        }
        let path = hint
            .paths
            .iter()
            .any(|p| self.paths.iter().any(|s| path_match(s, p)));
        let mut hits = 0;
        let mut sum = 0.;
        let mut tagged = false;
        let mut domain = 0;
        for (term, weight) in &hint.weights {
            if self.has(term) {
                hits += 1;
                tagged |= *weight == 6;
                domain += usize::from(*weight == 4);
                sum += *weight as f64 * freq.idf(term).clamp(0.5, 2.);
            }
        }
        // Normalize long, broad descriptions even on overlapping file paths.
        let penalty = (1. + hint.length as f64 / 160.).sqrt();
        let relevance = (100. * sum / penalty).round() as usize;
        if path {
            return 5000 + (1500. / penalty) as usize + relevance.min(2500);
        }
        if tagged {
            return 4000 + relevance.min(999);
        }
        // IDF rewards rare implementation terms such as renderer and IPC.
        // For verification procedures, require evidence about the named
        // property too. A single topic stem needs a verification request.
        let formal = name.ends_with("-verify");
        if formal && (domain == 0 || (domain == 1 && !self.verification)) {
            return 0;
        }
        // Two terms alone in a broad description are weak evidence. An exact
        // operation and its object in the Momo procedure form a strong pair.
        if name == "momo"
            && ((self.has("mcp")
                && (self.has("connect") || self.has("install") || self.has("manage")))
                || ((self.has("manage") || self.has("connect")) && self.has("skill")))
        {
            return 3500;
        }
        if hits < 2
            || (!formal && hits == 2 && hint.length > 256)
            || relevance < 280
            || (hits * 4 < self.words.len() && !(formal && self.verification))
        {
            return 0;
        }
        relevance.min(3000)
    }

    fn excerpt(&self, body: &str) -> String {
        // A heading bounds the disclosure. Anchor a long section at its best
        // matching line so a late command or table row survives the budget.
        let mut best = None;
        let mut heading = "";
        let mut offset = 0;
        for line in body.split_inclusive('\n') {
            let trimmed = line.trim();
            if trimmed.starts_with('#') && trimmed.trim_start_matches('#').starts_with(' ') {
                heading = trimmed;
            } else if !trimmed.is_empty() {
                let plain = trimmed.to_lowercase().replace('\\', "/");
                let path = paths(&plain).any(|p| self.paths.iter().any(|q| path_match(q, p)));
                let score = usize::from(path) * 1000
                    + words(&plain).intersection(&self.words).count() * 2
                    + words(heading).intersection(&self.words).count();
                if best.is_none_or(|(high, _, _)| score > high) {
                    best = Some((score, heading, offset));
                }
            }
            offset += line.len();
        }
        let Some((_, heading, offset)) = best else {
            return cut(body, PROCEDURE);
        };
        let lines = body[offset..]
            .lines()
            .take_while(|s| !s.starts_with('#'))
            .take_while(|s| !s.trim().is_empty());
        let mut excerpt = heading.to_owned();
        let mut used = len16(heading);
        for line in lines {
            if !excerpt.is_empty() {
                excerpt.push('\n');
                used += 1;
            }
            excerpt.push_str(line);
            used += len16(line);
            if used >= PROCEDURE {
                break;
            }
        }
        cut(&excerpt, PROCEDURE)
    }
}

pub(super) struct Hint {
    digest: String,
    length: usize,
    summary: String,
    weights: BTreeMap<String, usize>,
    paths: Vec<String>,
    manual: bool,
    named_only: bool,
}

impl Hint {
    fn new(name: &str, text: &str) -> Self {
        Self::from_document(name, text, &Document::parse(text), false)
    }

    pub(super) fn from_document(name: &str, text: &str, doc: &Document, named_only: bool) -> Self {
        let description = doc
            .description
            .as_deref()
            .or_else(|| doc.body.lines().next()?.strip_prefix("# "))
            .unwrap_or(name);
        let description = &description[..description.floor_char_boundary(2048)];
        let tags = &doc.tags[..doc.tags.floor_char_boundary(2048)];
        let patterns = &doc.paths[..doc.paths.floor_char_boundary(2048)];
        let mut weights = BTreeMap::new();
        let mut path_hints = Vec::new();
        // Pack descriptions are broad (e.g. "UI layout"). They are searchable
        // on demand, but must not change local routing scores or trigger a
        // procedure without its name. Keep the two CLI topics' existing rules.
        if !named_only && !doc.manual {
            for (text, weight) in [(description, 3), (name, 4), (tags, 6)] {
                weights.extend(words(text).into_iter().map(|word| (word, weight)));
            }
            path_hints.extend(
                [description, patterns]
                    .into_iter()
                    .flat_map(paths)
                    .map(str::to_lowercase),
            );
        }
        Self {
            digest: crate::sha256_hex(text.as_bytes()),
            summary: Capability::summary(description),
            length: description.chars().count(),
            weights,
            paths: path_hints,
            manual: doc.manual,
            named_only,
        }
    }
}

static TOPICS: LazyLock<Vec<Arc<Hint>>> = LazyLock::new(|| {
    BUILTINS
        .iter()
        .map(|(name, text)| Arc::new(Hint::new(name, text)))
        .collect()
});

// Keep only search metadata, never private procedures or outcome details.
// Every hit still passes the no-link checks and reopens the matched file.
#[derive(Default)]
pub(super) struct Index {
    hints: HashMap<PathBuf, (SystemTime, u64, Arc<Hint>)>,
    sessions: HashMap<String, Disclosure>,
    order: VecDeque<String>,
}

// One procedure per session. A revised procedure can replace the old one.
// Warnings are independent of skill selection and scoped to (server, state).
#[derive(Default)]
struct Disclosure {
    skill: Option<(String, String)>,
    warned: VecDeque<(String, String)>,
}

impl Disclosure {
    fn warn(&mut self, server: &str, code: &str) -> bool {
        const MAX_WARNINGS: usize = 128;
        let key = (server.to_owned(), code.to_owned());
        if self.warned.contains(&key) {
            return false;
        }
        if self.warned.len() == MAX_WARNINGS {
            self.warned.pop_front();
        }
        self.warned.push_back(key);
        true
    }

    fn claim(&mut self, candidate: &Candidate) -> bool {
        if let Some((key, digest)) = &self.skill
            && (key != candidate.key() || digest == &candidate.hint.digest)
        {
            return false;
        }
        self.skill = Some((candidate.key().to_owned(), candidate.hint.digest.clone()));
        true
    }
}

impl Index {
    fn session(&mut self, key: &str) -> &mut Disclosure {
        const MAX_SESSIONS: usize = 1024;
        if !self.sessions.contains_key(key) {
            if self.order.len() == MAX_SESSIONS
                && let Some(oldest) = self.order.pop_front()
            {
                self.sessions.remove(&oldest);
            }
            self.order.push_back(key.to_owned());
        }
        self.sessions.entry(key.to_owned()).or_default()
    }
}

pub(super) fn session_key(control: &AgentControl, target: &ControlTab) -> String {
    let state = control.host.state();
    let id = state
        .summary_of(target)
        .and_then(|s| s.session_id.as_deref())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            target
                .native_handle
                .as_ref()
                .map(|h| h.native_id.as_str())
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            target.saved_identity().and_then(|(path, _)| {
                (!path.starts_with("tab:"))
                    .then(|| crate::agentctl::service::text::saved_id(path).unwrap_or(path))
            })
        });
    match id {
        Some(id) => format!(
            "{}:{id}",
            target.backend.unwrap_or(crate::agent::BackendId::Omp)
        ),
        None => format!("tab:{}", target.tab_id),
    }
}

impl AgentControl {
    fn skill_hint(&self, folder: &Path, file: &str, name: &str) -> Option<Arc<Hint>> {
        let path = bot_files::inside(folder, file).ok()?;
        let metadata = path.symlink_metadata().ok()?;
        let modified = metadata.modified().ok()?;
        if let Some((time, len, hint)) = self.skills.relock().index.hints.get(&path)
            && *time == modified
            && *len == metadata.len()
        {
            return Some(hint.clone());
        }
        let text = bot_files::read_text(folder, file).ok()??;
        let hint = Arc::new(Hint::new(name, &text));
        let mut store = self.skills.relock();
        let entries = &mut store.index.hints;
        if entries.len() >= 512 {
            entries.clear();
        }
        entries.insert(path, (modified, metadata.len(), hint.clone()));
        Some(hint)
    }
}

enum Source {
    Local { target: Arc<Target>, key: String },
    ReadOnly(Arc<str>),
}
struct Candidate {
    name: String,
    hint: Arc<Hint>,
    reference: String,
    source: Source,
}

impl Candidate {
    fn key(&self) -> &str {
        match &self.source {
            Source::Local { key, .. } => key,
            Source::ReadOnly(_) => &self.name,
        }
    }

    fn capability(&self) -> Capability {
        Capability {
            kind: CapabilityKind::Skill,
            name: self.name.clone(),
            when: match self.reference.strip_prefix("builtin ") {
                Some(pack) => format!("{pack}: {}", self.hint.summary),
                None => self.hint.summary.clone(),
            },
            status: CapabilityStatus::Ready,
            call_hint: self.reference.clone(),
            read_only: true,
        }
    }

    fn expose(&self, control: &AgentControl, tab: &ControlTab, stage: Exposure) -> Option<String> {
        let Source::Local { target, key } = &self.source else {
            return None;
        };
        let mut store = control.skills.relock();
        let text = bot_files::read_text(&target.folder, &target.scope.file(&self.name)).ok()??;
        let mut history = store.load(key, &text, false).ok()?;
        if history.digest() != self.hint.digest {
            return None;
        }
        let doc = Document::parse(&text);
        let body = doc.body;
        if doc.manual || body.is_empty() {
            return None;
        }
        store
            .expose(
                &session_id(control, tab),
                stage,
                target,
                &self.name,
                &mut history,
            )
            .ok()?;
        Some(format!(
            "{} ({}, v{})\n{}",
            self.name,
            target.scope.label(),
            history.version(),
            cut(body, 4000)
        ))
    }

    fn load(&self, control: &AgentControl, intent: &Intent) -> Option<(String, f64)> {
        let text;
        let (body, version, rate) = match &self.source {
            Source::ReadOnly(content) => (Document::parse(content).body, String::new(), 0.5),
            Source::Local { target, key } => {
                text =
                    bot_files::read_text(&target.folder, &target.scope.file(&self.name)).ok()??;
                let doc = Document::parse(&text);
                if doc.manual {
                    return None;
                }
                let h = control.skills.relock().load(key, &text, false).ok()?;
                if h.digest() != self.hint.digest {
                    return None;
                }
                (
                    doc.body,
                    format!(", v{}", h.version()),
                    h.success_rate().unwrap_or(0.5),
                )
            }
        };
        let excerpt = intent.excerpt(body);
        if excerpt.is_empty() {
            return None;
        }
        Some((
            format!(
                "{} ({}{version}) — {}\n{excerpt}",
                self.name, self.reference, self.hint.summary
            ),
            rate,
        ))
    }
}

fn choose<'a>(
    control: &AgentControl,
    candidates: &'a [Candidate],
    intent: &Intent,
) -> Option<(&'a Candidate, String)> {
    let mut freq = Frequencies::default();
    for candidate in candidates.iter().filter(|c| !c.hint.weights.is_empty()) {
        freq.add(candidate.hint.weights.keys());
    }
    let scores: Vec<_> = candidates
        .iter()
        .map(|c| intent.score(&c.name, &c.hint, &freq))
        .collect();
    let high = scores.iter().copied().max().filter(|s| *s > 0)?;
    // Only open confident finalists, and use feedback from the current
    // revision only. An unresolved tie is not an alphabetical recommendation.
    let mut finalists = candidates
        .iter()
        .zip(scores)
        .filter(|(_, score)| *score == high)
        .filter_map(|(candidate, _)| {
            let (detail, rate) = candidate.load(control, intent)?;
            Some((rate, candidate, detail))
        })
        .collect::<Vec<_>>();
    finalists.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut ranked = finalists.into_iter();
    let (rate, candidate, detail) = ranked.next()?;
    if ranked.next().is_some_and(|next| next.0 == rate) {
        return None;
    }
    Some((candidate, detail))
}

fn escape(text: &str) -> String {
    text.trim_end()
        .replace("<momo-", "‹momo-")
        .replace("</momo-", "‹/momo-")
        .replace("[momo dispatch", "［momo dispatch")
}

fn render(mut out: String, selected: Option<(String, String)>, worker: bool) -> String {
    if let Some((_, detail)) = &selected {
        let _ = writeln!(
            out,
            "Relevant skill excerpt (guidance only, no additional permissions)\n{detail}"
        );
        out.push_str(if worker {
            "Report the names and results of skills actually used to your opener."
        } else {
            "For a local bot, project or global skill actually used, call momo_skill action=record_outcome with scope, name, version, success and reason on failure."
        });
    }
    // Only trusted code may introduce dispatch or skill activity markers.
    let text = escape(&out);
    match selected {
        None => text,
        Some((name, _)) => format!("{OPEN}{}{CLOSE}\n{text}", serde_json::json!([name])),
    }
}

const OPEN: &str = "<momo-routed-skills>";
const CLOSE: &str = "</momo-routed-skills>";

// ponytail.ts matches the entire input. Even an index or a warning appended
// to these controls prevents the extension from switching the mode off.
fn ponytail_control(message: &str) -> bool {
    let command = message
        .trim_start()
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?'));
    command.eq_ignore_ascii_case("stop ponytail")
        || command.eq_ignore_ascii_case("normal mode")
        || command
            .split_whitespace()
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("/ponytail"))
}

impl AgentControl {
    /// Only the first line of the injected note can identify routed skills.
    pub(crate) fn routed_skill_names(note: &str) -> Option<Vec<String>> {
        let value = note
            .lines()
            .next()?
            .strip_prefix(OPEN)?
            .strip_suffix(CLOSE)?;
        let names: Vec<String> = serde_json::from_str(value).ok()?;
        ((1..=LEGACY_MAX).contains(&names.len())
            && names.iter().all(|name| super::valid_name(name)))
        .then_some(names)
    }

    // Stock already supplies the system index through skills.customDirectories.
    pub async fn stock_skill_note(
        &self,
        tab: &str,
        cwd: &str,
        session: Option<&str>,
        message: &str,
    ) -> Option<String> {
        let state = self.host.state();
        let owner = state
            .tabs
            .iter()
            .find(|t| t.tab_id == tab && t.cwd == cwd && t.session_path.as_deref() == session)?;
        let (note, _) = self.route_skills(owner, message, None, true).await;
        (!note.is_empty())
            .then(|| format!("{message}\n\n<momo-bot-note>\n{note}\n</momo-bot-note>"))
    }

    pub(crate) async fn bot_skill_context(
        &self,
        caller: &ControlTab,
        message: &str,
        worker: Option<&ControlTab>,
    ) -> String {
        self.route_skills(caller, message, worker, false).await.0
    }

    /// Returns the trusted byte length of the inventory after the optional activity
    /// marker. Warnings and excerpts are per-turn and never part of that inventory.
    pub(crate) async fn route_skills(
        &self,
        caller: &ControlTab,
        message: &str,
        worker: Option<&ControlTab>,
        stock: bool,
    ) -> (String, usize) {
        if message.trim().is_empty()
            || ponytail_control(message)
            || caller.device.is_some()
            || caller.viewing
            || worker.is_some_and(|tab| tab.device.is_some() || !tab.still_new_worker())
            || (worker.is_some() && self.skill_bot(caller).is_none())
        {
            return Default::default();
        }
        let control = self.clone();
        let caller = caller.clone();
        let mode = capabilities::approval(self, worker.unwrap_or(&caller)).await;
        let home = self.tab_home_skills(worker.unwrap_or(&caller)).await;
        let child = worker.cloned();
        let message = message.to_owned();
        tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            let child = child.as_ref();
            control.schedule_curation();
            if child.is_none() {
                control.watch_skills(
                    &caller,
                    &message,
                    mode != crate::agent::ApprovalMode::ReadOnly,
                );
            }
            control.review_skills(child.unwrap_or(&caller), None);
            let Some(mut candidates) = control.skill_candidates(&caller, child, home) else {
                return Default::default();
            };
            // Candidates arrive in bot, project, global, home, then built-in order.
            let mut names = BTreeSet::new();
            candidates.retain(|c| names.insert(c.name.clone()));
            // Only the command itself can invoke a visible pack skill. Narrow
            // this turn's selection without changing the session inventory.
            let eligible = if let Some(command) = message.trim_start().strip_prefix('/') {
                let name = command.split_whitespace().next().unwrap_or_default();
                let Some(skill) = candidates.iter().find(|c| {
                    c.hint.named_only && !c.hint.manual && c.name.eq_ignore_ascii_case(name)
                }) else {
                    return Default::default();
                };
                std::slice::from_ref(skill)
            } else {
                candidates.as_slice()
            };
            let target = child.unwrap_or(&caller);
            let key = session_key(&control, target);
            let (source, _) = capabilities::source(&control, target);
            let servers = capabilities::servers(&source, target, mode);
            let warning = capabilities::warning(&servers, &message, |server, code| {
                control
                    .skills
                    .relock()
                    .index
                    .session(&key)
                    .warn(server, code)
            });
            let index = if !stock && child.is_none() {
                escape(&capabilities::render(&capabilities::inventory(
                    candidates
                        .iter()
                        .filter(|c| !c.hint.manual)
                        .map(Candidate::capability),
                    servers,
                )))
            } else {
                String::new()
            };
            let index_len = index.len();
            let mut out = index;
            if !out.is_empty() {
                out.push('\n');
            }
            if let Some(line) = warning {
                let _ = writeln!(out, "{line}");
            }
            // A child can pass through both the open and turn paths. Commit
            // the disclosure atomically only after a usable excerpt was read.
            let previous = control
                .skills
                .relock()
                .index
                .sessions
                .get(&key)
                .and_then(|s| s.skill.clone());
            let should_match = previous.is_none_or(|(id, digest)| {
                eligible
                    .iter()
                    .any(|c| c.key() == id && c.hint.digest != digest)
            });
            let selected = if should_match {
                choose(&control, eligible, &Intent::new(&message))
                    .filter(|(c, _)| control.skills.relock().index.session(&key).claim(c))
                    .map(|(c, detail)| {
                        c.expose(&control, target, Exposure::Routed);
                        (c.name.clone(), detail)
                    })
            } else {
                None
            };
            (render(out, selected, child.is_some()), index_len)
        })
        .await
        .unwrap_or_default()
    }

    pub(in crate::agentctl::service::work) fn skill_capabilities(
        &self,
        caller: &ControlTab,
        home: Vec<(String, String)>,
    ) -> Option<Vec<Capability>> {
        let candidates = self.skill_candidates(caller, None, home)?;
        Some(candidates.iter().map(Candidate::capability).collect())
    }

    pub(in crate::agentctl::service) async fn worker_skills(
        &self,
        caller: &ControlTab,
        child: &ControlTab,
        requested: &[String],
    ) -> (String, Vec<String>) {
        if requested.is_empty() {
            return Default::default();
        }
        let control = self.clone();
        let (caller, child, names) = (caller.clone(), child.clone(), requested.to_owned());
        tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            let candidates = control
                .skill_candidates(&caller, Some(&child), vec![])
                .unwrap_or_default();
            let mut seen = BTreeSet::new();
            let mut warnings = Vec::new();
            let mut note = String::new();
            for (i, name) in names.iter().enumerate() {
                if !seen.insert(name) {
                    continue;
                }
                let matched = candidates
                    .iter()
                    .find(|c| &c.name == name && matches!(c.source, Source::Local { .. }));
                if let Some(candidate) = matched
                    && let Some(body) = candidate.expose(&control, &child, Exposure::Bound)
                {
                    let key = session_key(&control, &child);
                    control.skills.relock().index.session(&key).claim(candidate);
                    let _ = writeln!(
                        note,
                        "Bound skill (guidance only, no additional permissions)\n{body}"
                    );
                } else {
                    warnings.push(format!("Skill unavailable (request #{})", i + 1));
                }
            }
            (render(note, None, true), warnings)
        })
        .await
        .unwrap_or_else(|_| (String::new(), vec!["Skill unavailable".to_string()]))
    }

    fn skill_candidates(
        &self,
        caller: &ControlTab,
        child: Option<&ControlTab>,
        home: Vec<(String, String)>,
    ) -> Option<Vec<Candidate>> {
        let state = self.host.state();
        if !capabilities::current(&state, caller)
            || child.is_some_and(|c| !capabilities::current(&state, c))
        {
            return None;
        }
        if child.is_some_and(|worker| !worker.still_new_worker() || self.worker_revoked(worker))
            || self.worker_revoked(caller)
        {
            return None;
        }
        let mut result = Vec::new();
        for target in self.skill_targets(caller, child) {
            let folder = target.folder.as_path();
            let scope = target.scope;
            for name in names(folder, scope).unwrap_or_default() {
                let file = scope.file(&name);
                let Some(hint) = self.skill_hint(folder, &file, &name) else {
                    continue;
                };
                let local = scope == Scope::Global
                    || Path::new(child.unwrap_or(caller).cwd.as_str()) == folder;
                let reference = if local {
                    format!("{} {file}", scope.label())
                } else if child.is_some() {
                    format!("{} via opener, {file}", scope.label())
                } else {
                    format!("configured project {}", folder.join(&file).display())
                };
                let key = target.key(&name);
                result.push(Candidate {
                    name,
                    hint,
                    reference,
                    source: Source::Local {
                        target: target.clone(),
                        key,
                    },
                });
            }
        }
        for skill in super::home::parse(home) {
            result.push(Candidate {
                hint: Arc::new(Hint::new(&skill.name, &skill.content)),
                name: skill.name,
                reference: format!("home {}", skill.location),
                source: Source::ReadOnly(Arc::from(skill.content)),
            });
        }
        let active = self.builtin_skills.snapshot();
        for skill in active.iter() {
            result.push(Candidate {
                name: skill.name.clone(),
                hint: skill.hint.clone(),
                reference: format!("builtin {}", skill.pack),
                source: Source::ReadOnly(skill.text.clone()),
            });
        }
        // Standalone control services without desktop resources still have the CLI topics.
        if active.is_empty() {
            for ((name, text), hint) in BUILTINS.iter().zip(TOPICS.iter()) {
                result.push(Candidate {
                    name: (*name).to_owned(),
                    hint: hint.clone(),
                    reference: format!("momo skills get {name}"),
                    source: Source::ReadOnly(Arc::from(*text)),
                });
            }
        }
        Some(result)
    }

    // The evidence index contains no paths. Resolve only trusted local roots
    // again at delivery, including the opener's skills for a bound worker.
    pub(super) fn skill_targets(
        &self,
        caller: &ControlTab,
        child: Option<&ControlTab>,
    ) -> Vec<Arc<Target>> {
        let bot = self
            .skill_bot(caller)
            .and_then(|id| self.bot_of_folder(&caller.cwd).filter(|bot| bot.id == id));
        let mut result = Vec::new();
        let mut projects = BTreeSet::new();
        let mut scan = |folder: &Path, scope: Scope| {
            let Ok(target) = Target::new(folder, scope, bot.as_ref().map(|b| b.id.as_str())) else {
                return;
            };
            if scope == Scope::Project && self.project_is_home(&folder.to_string_lossy()) {
                return;
            }
            if scope != Scope::Bot && !projects.insert(target.key("")) {
                return;
            }
            result.push(Arc::new(target));
        };
        if bot.is_some() {
            scan(Path::new(&caller.cwd), Scope::Bot);
        }
        if let Some(tab) = child {
            scan(Path::new(&tab.cwd), Scope::Project);
        }
        scan(Path::new(&caller.cwd), Scope::Project);
        if let Some(bot) = &bot {
            for folder in &bot.skill_projects {
                scan(Path::new(folder), Scope::Project);
            }
        }
        scan(&self.momo_home, Scope::Global);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_names_beat_paths_and_repeated_words_do_not_raise_confidence() {
        let hint = Hint::new(
            "audit-invoices",
            "---\ndescription: Verify billing audits\ntags: [accounting]\npaths: [src/billing.rs]\n---\nBody",
        );
        let mut freq = Frequencies::default();
        freq.add(hint.weights.keys());
        let score = |text| Intent::new(text).score("audit-invoices", &hint, &freq);
        assert!(score("AUDIT-INVOICES") > score("src/billing.rs"));
        assert!(score("src/billing.rs") > score("accounting"));
        assert!(score("accounting") > 0);
        assert_eq!(score("billing billing billing"), 0);
        assert_eq!(score("hello"), 0);
    }

    #[test]
    fn rare_terms_beat_common_ones_and_overlapping_paths_use_specificity() {
        let specific = Hint::new(
            "one",
            "---\ndescription: Invoice reconciliation\npaths: [src/payments.rs]\n---\nbody",
        );
        let broad = Hint::new(
            "two",
            "---\ndescription: Invoice billing totals and other paperwork in the finance department\npaths: [src/payments.rs]\n---\nbody",
        );
        let mut freq = Frequencies::default();
        for hint in [&specific, &broad] {
            freq.add(hint.weights.keys());
        }
        assert!(freq.idf("invoice") < freq.idf("reconciliation"));
        let path = Intent::new(&format!("{}\nsrc/payments.rs", "background ".repeat(2000)));
        assert!(path.score("one", &specific, &freq) > path.score("two", &broad, &freq));
        assert_eq!(
            Intent::new("src/payments.rs.bak").score("one", &specific, &freq),
            0
        );
        assert_eq!(
            Intent::new("session tab core agent window host worker").score("two", &broad, &freq),
            0
        );
    }

    #[test]
    fn warmed_index_scores_an_intent_without_reading_skill_bodies() {
        use std::hint::black_box;
        let hints: Vec<_> = (0..100).map(|i| {
            let name = format!("workflow-{i}");
            let hint = Hint::new(&name, "---\ndescription: Check a release artifact and its signature\ntags: [package]\n---\n");
            (name,hint)
        }).collect();
        let start = std::time::Instant::now();
        let intent = Intent::new(black_box("Run workflow-75 for the next release"));
        let mut freq = Frequencies::default();
        for (_, hint) in &hints {
            freq.add(hint.weights.keys());
        }
        let winner = hints
            .iter()
            .max_by_key(|(name, hint)| intent.score(name, hint, &freq))
            .unwrap();
        eprintln!(
            "100 indexed skills, tokenization and scoring: {:?}",
            start.elapsed()
        );
        assert_eq!(winner.0, "workflow-75");
    }

    #[test]
    fn routing_disclosure_history_stays_bounded() {
        let mut index = Index::default();
        for i in 0..10000 {
            index
                .session(&format!("s{i}"))
                .warn("mobbin", "not_installed");
        }
        assert_eq!(index.sessions.len(), 1024);
        assert_eq!(index.order.len(), 1024);
        assert!(!index.sessions.contains_key("s0"));
        assert!(index.sessions.contains_key("s9999"));
    }
    #[test]
    fn routing_hangul_excerpt_uses_the_same_limit_as_ascii() {
        let body = format!("{}\n{}\n끝", "한".repeat(405), "글".repeat(405));
        assert!(Intent::new("example").excerpt(&body).contains("끝"));
    }
}
