//! The Skills Hub and momo_skill share Momo's files and revision journal.
//! A backend may discover these files, but never selects the write destination.
mod attribution;
mod builtin;
pub(crate) use builtin::Builtins;
pub(super) mod episode;
mod history;
mod hub;
mod learning;
mod routing;
mod scan;
mod source;
use history::History;
pub(crate) use history::Store;

use std::{fs, io::ErrorKind, path::Path};

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::fail::Fail;
use super::{AgentControl, ControlTab, R, bot_files, fail};
use crate::relock::Relock;

pub(super) const MOMO_SKILLS: &str = ".momo/skills";

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Bot,
    Project,
    Global,
}

impl Scope {
    fn label(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Project => "project",
            Self::Global => "global",
        }
    }
    fn key(self, bot: Option<&str>, root: &Path, name: &str) -> String {
        match self {
            Self::Bot => format!("bot:{}:{name}", bot.expect("bot chat")),
            Self::Global => format!("global:{}:{name}", root.display()),
            Self::Project => format!("project:{}:{name}", root.display()),
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Bot => crate::paths::BOT_SKILLS,
            Self::Project | Self::Global => MOMO_SKILLS,
        }
    }
    fn disabled(self, name: &str) -> String {
        format!("{}.disabled", self.file(name))
    }
    fn file(self, name: &str) -> String {
        format!("{}/{name}/SKILL.md", self.dir())
    }
}

// A built-in may be requested, but can never be a writable Target.
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum RequestedScope {
    Builtin,
    #[serde(untagged)]
    Local(Scope),
}

const READ_ONLY: &str = "Built-in skills are read-only.";

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Args {
    action: String,
    // Only the Settings form can mark a new skill as owner-authored.
    #[serde(skip)]
    owner_authored: bool,
    #[serde(skip)]
    session: Option<attribution::SessionId>,
    scope: Option<RequestedScope>,
    name: Option<String>,
    description: Option<String>,
    body: Option<String>,
    success: Option<bool>,
    tokens_saved: Option<u64>,
    reason: Option<String>,
    workaround: Option<String>,
    version: Option<u32>,
    source: Option<String>,
    query: Option<String>,
    digest: Option<String>,
    accept_warning: Option<bool>,
}

fn valid_name(name: &str) -> bool {
    bot_files::skill_name_ok(name)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !matches!(name, "con" | "prn" | "aux" | "nul")
        && !matches!(
            name.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

fn required<'a>(field: &str, value: &'a Option<String>) -> R<&'a str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|x| !x.is_empty() && !x.contains('\0'))
        .ok_or_else(|| Fail::Tool(format!("Provide a nonempty {field}.")))
}

// Free text cannot safely distinguish a person's name or bare credential
// from an ordinary word. Keep only short diagnostic terms in both the
// journal and the cause section of a patch that could later be archived.
fn safe_reason(text: &str) -> String {
    const TERMS: &str = "missing invalid stale empty wrong expired outdated cache miss output input file path \
        config dependency build test tests check checks verification Verification error timeout failed \
        failure regression fix retry rollback 캐시 누락 오류 실패 빌드 테스트 검증 수정";
    let reason = text.trim();
    if let Some(version) = reason
        .strip_prefix("Verification regressed. Restored v")
        .and_then(|s| s.strip_suffix('.'))
        .and_then(|s| s.parse::<u32>().ok())
    {
        return format!("Verification regressed. Restored v{version}.");
    }
    if reason.len() <= 120
        && reason
            .split(' ')
            .all(|word| TERMS.split_whitespace().any(|term| term == word))
    {
        reason.to_owned()
    } else {
        "[redacted]".into()
    }
}

impl AgentControl {
    pub(in crate::agentctl::service) async fn skill_tool(
        &self,
        caller: &ControlTab,
        args: Args,
    ) -> R<String> {
        let state = self.host.state();
        if caller.device.is_some()
            || caller.viewing
            || !Path::new(&caller.cwd).is_absolute()
            || state.outside_callers.contains_key(&caller.tab_id)
        {
            return fail("momo_skill needs a local chat with a working folder.");
        }
        if args.scope == Some(RequestedScope::Builtin)
            && !matches!(args.action.as_str(), "view" | "list")
        {
            return fail(READ_ONLY);
        }
        if args.action == "catalog" {
            return Ok(source::catalog(args.query.as_deref().unwrap_or("")).to_string());
        }
        let bot = self.skill_bot(caller);
        if args.scope == Some(RequestedScope::Local(Scope::Bot)) && bot.is_none() {
            return fail("Bot scope requires a bot chat.");
        }
        let scope = match args.scope {
            Some(RequestedScope::Local(scope)) => scope,
            _ if bot.is_some() => Scope::Bot,
            _ => Scope::Project,
        };
        if scope == Scope::Project
            && self.project_is_home(&caller.cwd)
            && !matches!(args.action.as_str(), "scan" | "list")
            && !(args.action == "view" && !matches!(args.scope, Some(RequestedScope::Local(_))))
        {
            return fail("Skills under the home folder require global scope.");
        }
        let mut args = args;
        args.session = Some(attribution::session_id(self, caller));
        let candidate = if matches!(args.action.as_str(), "scan" | "install") {
            let source = required("source", &args.source)?;
            let candidate = source::fetch(source, Some(caller.cwd.clone().into())).await?;
            if args.action == "scan" {
                return Ok(candidate.preview().to_string());
            }
            candidate.verify(
                required("digest", &args.digest)?,
                args.accept_warning.unwrap_or(false),
            )?;
            if args.name.as_ref().is_some_and(|n| n != &candidate.name) {
                return fail("Skill name mismatch.");
            }
            args.name = Some(candidate.name.clone());
            Some(candidate)
        } else {
            None
        };
        if args.action != "list" {
            let name = required("name", &args.name)?;
            if !valid_name(name) || args.name.as_deref() != Some(name) {
                return fail("Invalid skill name.");
            }
            if !state.full_enabled
                && matches!(
                    args.action.as_str(),
                    "create" | "patch" | "delete" | "install"
                )
            {
                let file = self.skill_folder(caller, scope).join(scope.file(name));
                let (title, message) = if state.app.korean {
                    (
                        "스킬 변경",
                        format!("{} 작업을 허용할까요?\n{}", args.action, file.display()),
                    )
                } else {
                    (
                        "Change skill",
                        format!("Allow {} on {}?", args.action, file.display()),
                    )
                };
                if !self.host.confirm(&caller.tab_id, title, &message).await? {
                    return fail("The user declined the skill change.");
                }
            }
        }
        let control = self.clone();
        let caller = caller.clone();
        // Keep disk reads and the atomic writer's Windows retry off the runtime.
        tokio::task::spawn_blocking(move || {
            control.run_skill(&caller, bot.as_deref(), scope, &args, candidate)
        })
        .await
        .map_err(|e| Fail::other(e.to_string()))?
    }

    // A tab opened at home must not give the same SKILL.md a second
    // project history, or turn a local change into a global one.
    fn project_is_home(&self, cwd: &str) -> bool {
        crate::agentctl::runtime::same_bot_cwd(cwd, &self.momo_home.to_string_lossy())
    }

    fn skill_folder<'a>(&'a self, caller: &'a ControlTab, scope: Scope) -> &'a Path {
        match scope {
            Scope::Global => &self.momo_home,
            Scope::Bot | Scope::Project => Path::new(&caller.cwd),
        }
    }

    fn skill_bot(&self, caller: &ControlTab) -> Option<String> {
        let bot = self.bots();
        let chat = bot.of_folder(&caller.cwd)?;
        (chat.moving.is_none() && chat.has_session(caller.session_path.as_deref()?))
            .then(|| chat.id.clone())
    }

    fn run_skill(
        &self,
        caller: &ControlTab,
        bot: Option<&str>,
        scope: Scope,
        args: &Args,
        candidate: Option<source::Candidate>,
    ) -> R<String> {
        let _lifecycle = self.bot_moves.blocking_read();
        let state = self.host.state();
        if !state.enabled
            || !state.tabs.iter().any(|tab| {
                tab.tab_id == caller.tab_id
                    && tab.cwd == caller.cwd
                    && tab.device.is_none()
                    && !tab.viewing
                    && tab.session_path == caller.session_path
            })
            || self.skill_bot(caller).as_deref() != bot
            || self.worker_revoked(caller)
        {
            return fail("The local session or its skill folder changed.");
        }
        let target = |scope| hub::Target::new(self.skill_folder(caller, scope), scope, bot);
        let local_scopes = [Scope::Bot, Scope::Project, Scope::Global]
            .into_iter()
            .filter(|&s| {
                args.scope
                    .is_none_or(|scope| scope == RequestedScope::Local(s))
                    && (s != Scope::Bot || bot.is_some())
                    && (s != Scope::Project || !self.project_is_home(&caller.cwd))
            });
        if args.action != "list" {
            let name = required("name", &args.name)?;
            let mut scope = scope;
            if args.action == "view" {
                let mut found = None;
                for s in local_scopes {
                    if bot_files::inside(self.skill_folder(caller, s), &s.file(name))?.is_file() {
                        found = Some(s);
                        break;
                    }
                }
                if let Some(local) = found {
                    scope = local;
                } else {
                    if !matches!(args.scope, Some(RequestedScope::Local(_)))
                        && let Some(skill) = self
                            .builtin_skills
                            .snapshot()
                            .iter()
                            .find(|s| s.name == name)
                    {
                        let mut view = skill.summary();
                        view["content"] = json!(&*skill.text);
                        return Ok(view.to_string());
                    }
                    return fail("Skill not found.");
                }
            }
            let target = target(scope)?;
            if args.scope.is_none()
                && matches!(args.action.as_str(), "patch" | "delete" | "record_outcome")
                && !bot_files::inside(&target.folder, &scope.file(name))?.is_file()
                && self
                    .builtin_skills
                    .snapshot()
                    .iter()
                    .any(|s| s.name == name)
            {
                return fail(READ_ONLY);
            }
            let mut store = self.skills.relock();
            if let Some(candidate) = candidate {
                let existing = store.owner_skill(&target, name)?;
                if existing.as_ref().map(|s| s.history.version()) != args.version
                    || existing.as_ref().is_some_and(|s| !s.enabled)
                {
                    return fail("View the current version before updating an enabled skill.");
                }
                store.install(&target, &candidate, existing, self.now() as u64)?;
                return Ok(
                    json!({"installed":name,"scope":scope.label(),"review":candidate.review})
                        .to_string(),
                );
            }
            let result = store.apply(&target, args, self.now() as u64)?;
            return Ok(result.to_string());
        }
        let mut rows = Vec::new();
        for s in local_scopes {
            let target = target(s)?;
            let mut store = self.skills.relock();
            for name in names(&target.folder, s)? {
                match store.summary(&target.folder, s, &target.key(&name), &name) {
                    Ok(Some(summary)) => rows.push(summary),
                    Ok(None) => (),
                    Err(_) => rows.push(
                        json!({"name":name,"scope":s.label(),"error":"Unsafe or unreadable skill"}),
                    ),
                }
            }
        }
        if !matches!(args.scope, Some(RequestedScope::Local(_))) {
            rows.extend(
                self.builtin_skills
                    .snapshot()
                    .iter()
                    .map(builtin::Skill::summary),
            );
        }
        Ok(json!({"skills":rows}).to_string())
    }
}

fn names(folder: &Path, scope: Scope) -> R<Vec<String>> {
    let dir = bot_files::inside_dir(folder, scope.dir())?;
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return fail(format!("Cannot list skills: {e}")),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| Fail::other(e.to_string()))?;
        if let Ok(name) = entry.file_name().into_string()
            && valid_name(&name)
            && entry.file_type().is_ok_and(|ty| ty.is_dir())
        {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

impl Store {
    fn summary(&mut self, folder: &Path, scope: Scope, key: &str, name: &str) -> R<Option<Value>> {
        let Some(body) = bot_files::read_text(folder, &scope.file(name))? else {
            return Ok(None);
        };
        let mut summary = self
            .load(key, &body, false)?
            .describe(name, scope.label(), None);
        // Show a one-line index hint, including hand-written skills. The
        // complete original frontmatter is always available through view.
        if let Some(description) = routing::Document::parse(&body).description {
            summary["description"] = json!(super::one_line(&description, 500));
        }
        Ok(Some(summary))
    }

    fn apply(&mut self, target: &hub::Target, args: &Args, now: u64) -> R<Value> {
        let name = required("name", &args.name)?;
        if !valid_name(name) {
            return fail("Invalid skill name.");
        }
        let scope = target.scope;
        let folder = &target.folder;
        let key = &target.key(name);
        let rel = scope.file(name);
        let old = bot_files::read_text(folder, &rel)?;
        let mut history = match (&old, args.action.as_str()) {
            (None, "create") => History::default(),
            (Some(_), "create") => return fail("Skill already exists. View it before patching."),
            (None, _) => return fail("Skill not found."),
            (Some(content), _) => self.load(key, content, args.action == "view")?,
        };
        if args.version.is_some_and(|v| v != history.version()) {
            return fail("Skill version changed. View it again.");
        }
        let content = old.as_deref().unwrap_or("");
        let next = match args.action.as_str() {
            "view" => {
                if let Some(session) = &args.session {
                    self.expose(
                        session,
                        attribution::Exposure::Viewed,
                        target,
                        name,
                        &mut history,
                    )?;
                }
                return Ok(history.describe(name, scope.label(), Some(content)));
            }
            "create" => {
                if bot_files::read_text(folder, &scope.disabled(name))?.is_some() {
                    return fail("This skill is disabled. The owner can enable it in Settings.");
                }
                let description = required("description", &args.description)?;
                if description.chars().any(char::is_control)
                    || description.contains(['\u{2028}', '\u{2029}'])
                {
                    return fail("Use a single line description.");
                }
                let body = required("body", &args.body)?;
                format!(
                    "---\nname: {}\ndescription: {}\n---\n\n{body}\n",
                    json!(name),
                    json!(description)
                )
            }
            "patch" => {
                let reason = safe_reason(required("reason", &args.reason)?);
                let workaround = required("workaround", &args.workaround)?;
                format!(
                    "{}\n\n## Troubleshooting\n\n**Cause:** {reason}\n\n**Workaround:** {workaround}\n",
                    content.trim_end_matches(['\r', '\n'])
                )
            }
            "record_outcome" => {
                let Some(success) = args.success else {
                    return fail("record_outcome needs success.");
                };
                let reason = if success {
                    None
                } else {
                    Some(required("reason", &args.reason)?.to_owned())
                };
                if let Some(session) = &args.session
                    && !history.manual(self.uses.receipt_id(session, key, history.version()))
                {
                    return Ok(history.describe(name, scope.label(), None));
                }
                history.record(success, args.tokens_saved.unwrap_or(0), reason);
                self.save(key, &history)?;
                return Ok(history.describe(name, scope.label(), None));
            }
            "delete" => {
                self.delete_skill(folder, &rel, key, content, &history)?;
                return Ok(json!({"deleted":name,"scope":scope.label()}));
            }
            _ => return fail("Unknown skill action."),
        };
        if args.owner_authored || scope == Scope::Global {
            hub::review_owned(scan::scan(&next).risk)?;
        }
        let change = Change {
            key,
            folder,
            rel: &rel,
            old: old.as_deref(),
            action: if args.owner_authored {
                "author"
            } else {
                &args.action
            },
            now,
            reason: args.reason.clone(),
        };
        self.replace(&change, &mut history, &next)?;
        Ok(history.describe(name, scope.label(), None))
    }

    fn replace(&mut self, change: &Change<'_>, history: &mut History, next: &str) -> R<()> {
        let Change {
            folder,
            key,
            rel,
            old,
            action,
            now,
            ref reason,
        } = *change;
        bot_files::check_skill_destination(folder)?;
        if next.trim().is_empty() || next.contains('\0') {
            return fail("Empty or invalid skill.");
        }
        if next.len() > bot_files::FILE_MAX {
            return fail("The resulting SKILL.md is too large.");
        }
        if let Some(content) = old {
            if content == next {
                return Ok(());
            }
            self.archive(key, history, content)?;
        }
        let revision = history.revision(next, action, Some(now), reason.clone())?;
        history.stage(revision);
        self.save(key, history)?;
        if !bot_files::replace_text(folder, rel, old, next)? {
            return fail("Skill changed while editing. View it again.");
        }
        self.prune_snapshot(key, history);
        history.commit_staged();
        // The digest-bound pending revision already covers a failed final
        // save. Finalize it now so even an immediate manual edit keeps it.
        if let Err(error) = self.save(key, history) {
            eprintln!(
                "[skills] revision awaiting reconciliation: {}",
                error.message()
            );
        }
        Ok(())
    }
}

struct Change<'a> {
    folder: &'a Path,
    key: &'a str,
    rel: &'a str,
    old: Option<&'a str>,
    action: &'a str,
    now: u64,
    reason: Option<String>,
}
