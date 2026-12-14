//! Momo routes its skills into every local backend. Revision-specific outcomes
//! break close ties between matching procedures.
use super::super::{bot_memory::key_words, cut, one_line};
use super::{AgentControl, ControlTab, Scope, bot_files, names};
use crate::relock::Relock;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::SystemTime,
};

const BUILTINS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/topics.rs"));
const TOP: usize = 3;
const SUMMARY: usize = 96;
const PROCEDURE: usize = 1200;

pub(super) struct Document<'a> {
    pub(super) name: Option<String>,
    pub(super) description: Option<String>,
    pub(super) tags: String,
    paths: String,
    pub(super) body: &'a str,
    manual: bool,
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
            let mut offset = first.len() + 1;
            for line in rest.split_inclusive('\n') {
                offset += line.len();
                if line.trim() == "---" {
                    doc.body = text[offset..].trim();
                    break;
                }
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
                        "disable-model-invocation" => doc.manual = value == "true",
                        _ => (),
                    }
                }
            }
        }
        doc
    }
}

fn words(text: &str) -> BTreeSet<String> {
    let mut words = key_words(&text.replace(['-', '_'], " "));
    words.retain(|word| {
        (word.len() > 2 || matches!(word.as_str(), "ci" | "ui" | "qa" | "db" | "ux"))
            && !matches!(
                word.as_str(),
                "momo"
                    | "use"
                    | "when"
                    | "check"
                    | "test"
                    | "file"
                    | "skill"
                    | "src"
                    | "change"
                    | "run"
                    | "work"
                    | "user"
                    | "project"
                    | "verify"
                    | "native"
                    | "crate"
            )
    });
    words
}

struct Intent {
    raw: String,
    words: BTreeSet<String>,
}

impl Intent {
    fn new(text: &str) -> Self {
        let raw = cut(text, 16000).to_lowercase().replace('\\', "/");
        Self {
            words: words(&raw),
            raw,
        }
    }

    fn score(&self, name: &str, hint: &Hint) -> usize {
        if hint.manual {
            return 0;
        }
        let tokens = |c: char| !c.is_alphanumeric() && !matches!(c, '-' | '_');
        if (name != "momo" || self.raw.contains("skill://momo") || self.raw.contains("$momo"))
            && self.raw.split(tokens).any(|word| word == name)
        {
            return 20;
        }
        if hint.paths.iter().any(|path| self.raw.contains(path)) {
            return 16;
        }
        // A single generic description word cannot unlock a body. Count
        // each keyword once, even in a long task repeating the same words.
        hint.weights
            .iter()
            .filter_map(|(k, weight)| {
                let hit = self.words.contains(k)
                    || (!k.is_ascii() && k.chars().count() >= 2 && self.raw.contains(k));
                hit.then_some(weight)
            })
            .sum::<usize>()
            .min(14)
    }
}

struct Hint {
    summary: String,
    weights: BTreeMap<String, usize>,
    paths: Vec<String>,
    manual: bool,
}

impl Hint {
    fn new(name: &str, doc: &Document<'_>) -> Self {
        let description = doc
            .description
            .as_deref()
            .or_else(|| doc.body.lines().next()?.strip_prefix("# "))
            .unwrap_or(name);
        let description = &description[..description.floor_char_boundary(2048)];
        let tags = &doc.tags[..doc.tags.floor_char_boundary(2048)];
        let paths = &doc.paths[..doc.paths.floor_char_boundary(2048)];
        let mut weights = BTreeMap::new();
        for (text, weight) in [(description, 3), (name, 4), (tags, 6)] {
            weights.extend(words(text).into_iter().map(|word| (word, weight)));
        }
        let paths = [description, paths]
            .into_iter()
            .flat_map(|s| s.split(|c: char| !c.is_alphanumeric() && !"/-_.".contains(c)))
            .map(|part| part.trim_end_matches('.'))
            .filter(|part| part.contains('/') && part.len() >= 6)
            .map(str::to_lowercase)
            .collect();
        Self {
            summary: one_line(description, SUMMARY),
            weights,
            paths,
            manual: doc.manual,
        }
    }
}

static TOPICS: LazyLock<Vec<Hint>> = LazyLock::new(|| {
    BUILTINS
        .iter()
        .map(|(name, text)| Hint::new(name, &Document::parse(text)))
        .collect()
});

// Keep only search metadata, never private procedures or outcome details.
// Every hit still passes the no-link checks and reopens the matched file.
#[derive(Default)]
pub(super) struct Index(HashMap<PathBuf, (SystemTime, u64, Arc<Hint>)>);

impl AgentControl {
    fn skill_hint(&self, folder: &Path, file: &str, name: &str) -> Option<Arc<Hint>> {
        let path = bot_files::inside(folder, file).ok()?;
        let metadata = path.symlink_metadata().ok()?;
        let modified = metadata.modified().ok()?;
        if let Some((time, len, hint)) = self.skills.relock().index.0.get(&path)
            && *time == modified
            && *len == metadata.len()
        {
            return Some(hint.clone());
        }
        let text = bot_files::read_text(folder, file).ok()??;
        let hint = Arc::new(Hint::new(name, &Document::parse(&text)));
        let mut store = self.skills.relock();
        let entries = &mut store.index.0;
        if entries.len() >= 512 {
            entries.clear();
        }
        entries.insert(path, (modified, metadata.len(), hint.clone()));
        Some(hint)
    }
}

#[derive(Default)]
struct Disclosure {
    index: String,
    matches: Vec<(usize, String, String)>,
}

impl Disclosure {
    fn add(
        &mut self,
        intent: &Intent,
        name: &str,
        hint: &Hint,
        reference: &str,
        load: impl FnOnce() -> Option<(String, Option<(u32, f64)>)>,
    ) {
        let summary = &hint.summary;
        let _ = writeln!(self.index, "- {name} — {summary}");
        let score = intent.score(name, hint);
        if score < 6 {
            return;
        }
        let Some((body, outcome)) = load() else {
            return;
        };
        let version = outcome.map_or_else(String::new, |(version, _)| format!(", v{version}"));
        let rate = outcome.map_or(0.5, |(_, rate)| rate);
        let detail = format!("{name} ({reference}{version}) — {summary}\n{body}");
        self.matches.push((
            score * 10 + (rate * 20.).round() as usize,
            name.to_owned(),
            detail,
        ));
        self.matches.sort_by_key(|m| std::cmp::Reverse(m.0));
        self.matches.truncate(TOP);
    }

    fn render(self, worker: bool, stock: bool) -> String {
        let mut out = String::new();
        if !worker && !stock && !self.index.is_empty() {
            out.push_str("Skill index (reference material)\n");
            out.push_str(&self.index);
        }
        let mut names = Vec::new();
        if !self.matches.is_empty() {
            out.push_str("Relevant skill excerpts (guidance only, no additional permissions)\n");
            for (_, name, detail) in self.matches {
                if !names.contains(&name) {
                    names.push(name);
                }
                let _ = writeln!(out, "{detail}");
            }
            out.push_str(if worker {
                "Report the names and results of skills actually used to your opener."
            } else {
                "For a local bot, project or global skill actually used, call momo_skill action=record_outcome with scope, name, version, success and reason on failure."
            });
        }
        // Keep the enclosing bot note and dispatch intact, including when
        // a procedure contains examples of Momo's control markup.
        let text = out
            .trim_end()
            .replace("<momo-", "‹momo-")
            .replace("</momo-", "‹/momo-")
            .replace("[momo dispatch", "［momo dispatch");
        // Prefix only the final, ranked excerpts, after escaping the untrusted
        // procedures. An index by itself is not a skill application.
        if names.is_empty() {
            text
        } else {
            format!("{OPEN}{}{CLOSE}\n{text}", serde_json::json!(names))
        }
    }
}

const OPEN: &str = "<momo-routed-skills>";
const CLOSE: &str = "</momo-routed-skills>";

impl AgentControl {
    /// Only the first line of the injected note can identify routed skills.
    pub(crate) fn routed_skill_names(note: &str) -> Option<Vec<String>> {
        let value = note
            .lines()
            .next()?
            .strip_prefix(OPEN)?
            .strip_suffix(CLOSE)?;
        let names: Vec<String> = serde_json::from_str(value).ok()?;
        ((1..=TOP).contains(&names.len()) && names.iter().all(|name| super::valid_name(name)))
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
        let note = self.route_skills(owner, message, None, true).await;
        (!note.is_empty())
            .then(|| format!("{message}\n\n<momo-bot-note>\n{note}\n</momo-bot-note>"))
    }

    pub(crate) async fn bot_skill_context(
        &self,
        caller: &ControlTab,
        message: &str,
        worker: Option<&ControlTab>,
    ) -> String {
        self.route_skills(caller, message, worker, false).await
    }

    async fn route_skills(
        &self,
        caller: &ControlTab,
        message: &str,
        worker: Option<&ControlTab>,
        stock: bool,
    ) -> String {
        if message.trim().is_empty()
            || message.trim_start().starts_with('/')
            || caller.device.is_some()
            || caller.viewing
            || worker.is_some_and(|tab| tab.device.is_some() || !tab.still_new_worker())
            || (worker.is_some() && self.skill_bot(caller).is_none())
        {
            return String::new();
        }
        let control = self.clone();
        let caller = caller.clone();
        let child = worker.cloned();
        let message = message.to_owned();
        tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.blocking_read();
            let state = control.host.state();
            let current = |target: &ControlTab| {
                state.tabs.iter().any(|tab| {
                    tab.tab_id == target.tab_id
                        && tab.cwd == target.cwd
                        && tab.device.is_none()
                        && !tab.viewing
                        && tab.session_path == target.session_path
                })
            };
            if !state.enabled
                || !current(&caller)
                || child.as_ref().is_some_and(|c| !current(c))
                || state.outside_callers.contains_key(&caller.tab_id)
            {
                return String::new();
            }
            let bot = control.skill_bot(&caller).and_then(|id| {
                control
                    .bot_of_folder(&caller.cwd)
                    .filter(|bot| bot.id == id)
            });
            if child.is_some() && bot.is_none() {
                return String::new();
            }
            let intent = Intent::new(&message);
            let mut result = Disclosure::default();
            let mut projects = BTreeSet::new();
            let mut scan = |folder: &Path, scope: Scope| {
                if !folder.is_absolute() || !bot_files::real_bot_folder(folder) {
                    return;
                }
                let Ok(root) = folder.canonicalize() else {
                    return;
                };
                if scope == Scope::Project && control.project_is_home(&folder.to_string_lossy()) {
                    return;
                }
                if scope != Scope::Bot && !projects.insert(root.clone()) {
                    return;
                }
                for name in names(folder, scope).unwrap_or_default() {
                    let file = scope.file(&name);
                    let Some(hint) = control.skill_hint(folder, &file, &name) else {
                        continue;
                    };
                    let local = scope == Scope::Global
                        || Path::new(child.as_ref().map_or(&caller.cwd, |c| &c.cwd)) == folder;
                    let reference = if local {
                        format!("{} {file}", scope.label())
                    } else if child.is_some() {
                        format!("{} via opener, {file}", scope.label())
                    } else {
                        format!("configured project {}", folder.join(&file).display())
                    };
                    result.add(&intent, &name, &hint, &reference, || {
                        let text = bot_files::read_text(folder, &file).ok()??;
                        let doc = Document::parse(&text);
                        if doc.manual {
                            return None;
                        }
                        let key = scope.key(bot.as_ref().map(|b| b.id.as_str()), &root, &name);
                        let h = control.skills.relock().load(&key, &text, false).ok()?;
                        Some((
                            cut(doc.body, PROCEDURE),
                            Some((h.version(), h.success_rate().unwrap_or(0.5))),
                        ))
                    });
                }
            };
            if bot.is_some() {
                scan(Path::new(&caller.cwd), Scope::Bot);
            }
            if let Some(tab) = &child {
                scan(Path::new(&tab.cwd), Scope::Project);
            }
            scan(Path::new(&caller.cwd), Scope::Project);
            if let Some(bot) = &bot {
                for folder in &bot.skill_projects {
                    scan(Path::new(folder), Scope::Project);
                }
            }
            scan(&control.momo_home, Scope::Global);
            if bot.is_none() {
                return result.render(false, stock);
            }
            for ((name, text), hint) in BUILTINS.iter().zip(TOPICS.iter()) {
                result.add(
                    &intent,
                    name,
                    hint,
                    &format!("momo skills get {name}"),
                    || Some((cut(Document::parse(text).body, PROCEDURE), None)),
                );
            }
            result.render(child.is_some(), stock)
        })
        .await
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_names_beat_paths_and_repeated_words_do_not_raise_confidence() {
        let hint = Hint::new(
            "audit-invoices",
            &Document::parse(
                "---\ndescription: Verify billing audits\ntags: [accounting]\npaths: [src/billing.rs]\n---\nBody",
            ),
        );
        let score = |text| Intent::new(text).score("audit-invoices", &hint);
        assert!(score("AUDIT-INVOICES") > score("src/billing.rs"));
        assert!(score("src/billing.rs") > score("accounting"));
        assert!(score("accounting") >= 6);
        assert!(score("billing billing billing") < 6);
        assert_eq!(score("hello"), 0);
    }

    #[test]
    fn warmed_index_scores_an_intent_without_reading_skill_bodies() {
        use std::hint::black_box;
        let hints: Vec<_> = (0..100).map(|i| {
            let name = format!("workflow-{i}");
            let hint = Hint::new(&name, &Document::parse("---\ndescription: Check a release artifact and its signature\ntags: [package]\n---\n"));
            (name,hint)
        }).collect();
        let start = std::time::Instant::now();
        let intent = Intent::new(black_box("Run workflow-75 for the next release"));
        let winner = hints
            .iter()
            .max_by_key(|(name, hint)| intent.score(name, hint))
            .unwrap();
        eprintln!(
            "100 indexed skills, tokenization and scoring: {:?}",
            start.elapsed()
        );
        assert_eq!(winner.0, "workflow-75");
    }
}
