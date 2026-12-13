//! Runtime-neutral workflows for the local chat folder. Stock's manage-skill
//! owns its package roots and mutation queue inside omp. These two Momo roots
//! also serve sessions with no omp process.
pub(super) mod episode;
mod history;
use history::History;
pub(crate) use history::Store;

use std::{fs, io::ErrorKind, path::Path};

use serde::Deserialize;
use serde_json::{Value, json};

use super::super::fail::Fail;
use super::{AgentControl, ControlTab, R, bot_files, fail};
use crate::relock::Relock;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Bot,
    Project,
}

impl Scope {
    fn label(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Project => "project",
        }
    }
    fn dir(self) -> &'static str {
        match self {
            Self::Bot => crate::paths::BOT_SKILLS,
            Self::Project => ".momo/skills",
        }
    }
    fn file(self, name: &str) -> String {
        format!("{}/{name}/SKILL.md", self.dir())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Args {
    action: String,
    scope: Option<Scope>,
    name: Option<String>,
    description: Option<String>,
    body: Option<String>,
    success: Option<bool>,
    tokens_saved: Option<u64>,
    reason: Option<String>,
    workaround: Option<String>,
    version: Option<u32>,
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
        let bot = self.skill_bot(caller);
        if args.scope == Some(Scope::Bot) && bot.is_none() {
            return fail("Bot scope requires a bot chat.");
        }
        let scope = args.scope.unwrap_or(if bot.is_some() {
            Scope::Bot
        } else {
            Scope::Project
        });
        if args.action != "list" {
            let name = required("name", &args.name)?;
            if !valid_name(name) || args.name.as_deref() != Some(name) {
                return fail("Invalid skill name.");
            }
            if !state.full_enabled && matches!(args.action.as_str(), "create" | "patch" | "delete")
            {
                let file = Path::new(&caller.cwd).join(scope.file(name));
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
            control.run_skill(&caller, bot.as_deref(), scope, &args)
        })
        .await
        .map_err(|e| Fail::other(e.to_string()))?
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
    ) -> R<String> {
        let _lifecycle = self.bot_moves.blocking_read();
        let mut store = self.skills.relock();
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
        let folder = Path::new(&caller.cwd);
        if !bot_files::real_bot_folder(folder) {
            return fail("The skill root must be a real folder.");
        }
        let root = fs::canonicalize(folder).map_err(|e| Fail::other(e.to_string()))?;
        let key = |scope: Scope, name: &str| match scope {
            Scope::Bot => format!("bot:{}:{name}", bot.expect("bot chat")),
            Scope::Project => format!("project:{}:{name}", root.display()),
        };
        if args.action != "list" {
            let name = required("name", &args.name)?;
            let result = store.apply(folder, scope, &key(scope, name), args, self.now() as u64)?;
            return Ok(result.to_string());
        }
        let mut rows = Vec::new();
        for s in [Scope::Bot, Scope::Project] {
            if args.scope.is_some_and(|scope| scope != s) || (s == Scope::Bot && bot.is_none()) {
                continue;
            }
            for name in names(folder, s)? {
                match store.summary(folder, s, &key(s, &name), &name) {
                    Ok(Some(summary)) => rows.push(summary),
                    Ok(None) => (),
                    Err(_) => rows.push(
                        json!({"name":name,"scope":s.label(),"error":"Unsafe or unreadable skill"}),
                    ),
                }
            }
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
        let mut lines = body.lines();
        if lines.next() == Some("---")
            && let Some(line) = lines
                .take_while(|line| *line != "---")
                .find_map(|line| line.strip_prefix("description:"))
        {
            let description = serde_json::from_str::<String>(line.trim())
                .unwrap_or_else(|_| line.trim().to_owned());
            summary["description"] = json!(super::one_line(&description, 500));
        }
        Ok(Some(summary))
    }

    fn apply(&mut self, folder: &Path, scope: Scope, key: &str, args: &Args, now: u64) -> R<Value> {
        let name = required("name", &args.name)?;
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
            "view" => return Ok(history.describe(name, scope.label(), Some(content))),
            "create" => {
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
                let reason = required("reason", &args.reason)?;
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
                history.record(success, args.tokens_saved.unwrap_or(0), reason);
                self.save(key, &history)?;
                return Ok(history.describe(name, scope.label(), None));
            }
            "delete" => {
                let path = bot_files::inside(folder, &rel)?;
                if bot_files::read_text(folder, &rel)? != old {
                    return fail("Skill changed before deletion.");
                }
                fs::remove_file(&path).map_err(|e| Fail::other(e.to_string()))?;
                // Never recursively remove the user's scripts or references.
                let _ = fs::remove_dir(path.parent().expect("skill folder"));
                self.remove(key)?;
                return Ok(json!({"deleted":name,"scope":scope.label()}));
            }
            _ => return fail("Unknown skill action."),
        };
        if next.len() > bot_files::FILE_MAX {
            return fail("The resulting SKILL.md is too large.");
        }
        let revision = history.revision(&next, &args.action, Some(now), args.reason.clone())?;
        history.stage(revision);
        self.save(key, &history)?;
        if !bot_files::replace_text(folder, &rel, old.as_deref(), &next)? {
            return fail("Skill changed while editing. View it again.");
        }
        history.commit_staged();
        // The digest-bound pending revision already covers a failed final
        // save. Finalize it now so even an immediate manual edit keeps it.
        if let Err(error) = self.save(key, &history) {
            eprintln!(
                "[skills] revision awaiting reconciliation: {}",
                error.message()
            );
        }
        Ok(history.describe(name, scope.label(), None))
    }
}
