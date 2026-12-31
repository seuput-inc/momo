//! Owner-only operations on a bot's own skills. Renaming the entry point keeps disabled
//! workflows out of both stock discovery and momo_skill, without rewriting instructions.
use super::hub::Target;
use super::*;
use crate::agentctl::journal::bots::BotRecord;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Skills,
    Memory,
    Curate,
    Preview {
        name: String,
        digest: String,
    },
    Toggle {
        name: String,
        digest: String,
        enabled: bool,
    },
    Delete {
        name: String,
        digest: String,
    },
}

pub(super) struct Skill {
    pub rel: String,
    pub enabled: bool,
    pub content: String,
    pub history: History,
}

impl Store {
    pub(super) fn owner_skill(&mut self, target: &Target, name: &str) -> R<Option<Skill>> {
        if !valid_name(name) {
            return fail("Invalid skill name.");
        }
        let active = target.scope.file(name);
        let inactive = target.scope.disabled(name);
        let (rel, enabled, content) = match (
            bot_files::read_text(&target.folder, &active)?,
            bot_files::read_text(&target.folder, &inactive)?,
        ) {
            (None, None) => return Ok(None),
            (Some(body), None) => (active, true, body),
            (None, Some(body)) => (inactive, false, body),
            (Some(_), Some(_)) => return fail("Both enabled and disabled versions exist."),
        };
        let history = self.load(&target.key(name), &content, false)?;
        Ok(Some(Skill {
            rel,
            enabled,
            content,
            history,
        }))
    }

    pub(super) fn delete_skill(
        &mut self,
        folder: &Path,
        rel: &str,
        key: &str,
        content: &str,
        history: &History,
    ) -> R<()> {
        bot_files::check_skill_destination(folder)?;
        let path = bot_files::inside(folder, rel)?;
        if bot_files::read_text(folder, rel)?.as_deref() != Some(content) {
            return fail("Skill changed before deletion.");
        }
        fs::remove_file(&path).map_err(|e| Fail::other(e.to_string()))?;
        // Never recursively remove the user's scripts or references.
        let _ = fs::remove_dir(path.parent().expect("skill folder"));
        self.remove_snapshots(key, history)?;
        self.remove(key)
    }

    pub(super) fn checked_skill(&mut self, target: &Target, name: &str, digest: &str) -> R<Skill> {
        let Some(skill) = self.owner_skill(target, name)? else {
            return fail("Skill not found.");
        };
        if digest != skill.history.digest() {
            return fail("Skill changed. Refresh before continuing.");
        }
        Ok(skill)
    }

    pub(super) fn set_enabled(
        &mut self,
        target: &Target,
        name: &str,
        skill: &Skill,
        enabled: bool,
    ) -> R<()> {
        self.move_skill(target, name, skill, enabled, false)
    }

    pub(super) fn move_skill(
        &mut self,
        target: &Target,
        name: &str,
        skill: &Skill,
        enabled: bool,
        archive: bool,
    ) -> R<()> {
        if enabled != skill.enabled {
            bot_files::check_skill_destination(&target.folder)?;
            let rel = if enabled {
                target.scope.file(name)
            } else {
                target.scope.disabled(name)
            };
            let from = bot_files::inside(&target.folder, &skill.rel)?;
            let to = bot_files::inside(&target.folder, &rel)?;
            let move_checked = || {
                if bot_files::read_text(&target.folder, &skill.rel)?.as_deref()
                    != Some(skill.content.as_str())
                    || (archive
                        && modified(&target.folder, &skill.rel).ok() != skill.history.modified())
                {
                    return fail("Skill changed before moving.");
                }
                move_entry(&from, &to).map_err(|e| Fail::other(e.to_string()))
            };
            let state = &skill.history.curation;
            let record = archive
                || state.archived
                || state.stale_since.is_some()
                || (enabled && skill.history.reviewable());
            if !record {
                return move_checked();
            }
            // Save first so a failed write never silently disables an entry.
            // An interrupted archive is shown as archived only if moved.
            let key = target.key(name);
            let mut next = skill.history.clone();
            next.curation.archived = archive;
            next.curation.stale_since = None;
            if enabled {
                next.curation.touch(crate::clock::now_ms());
            }
            self.save(&key, &next)?;
            if let Err(error) = move_checked() {
                self.save(&key, &skill.history)?;
                return Err(error);
            }
        }
        Ok(())
    }

    pub(super) fn rows(
        &mut self,
        target: &Target,
        control: Option<&AgentControl>,
    ) -> R<Vec<Value>> {
        let mut rows = vec![];
        let mut seen = std::collections::HashMap::new();
        for name in names(&target.folder, target.scope)? {
            match self.owner_skill(target, &name) {
                Ok(Some(mut skill)) => {
                    if let Some(control) = control {
                        skill.history.refresh(control);
                    }
                    let mut row = skill.history.owner_summary(&name, skill.enabled);
                    let doc = routing::Document::parse(&skill.content);
                    skill.history.curation.annotate(
                        &mut seen,
                        &name,
                        skill.enabled,
                        doc.body,
                        &mut row,
                    );
                    row["description"] = json!(doc.description);
                    row["tags"] = json!(doc.tags);
                    row["scope"] = json!(target.scope.label());
                    row["bot"] = json!(target.bot);
                    row["location"] = json!(target.folder.join(skill.rel));
                    rows.push(row)
                }
                Ok(None) => (),
                Err(_) => rows.push(json!({"name":name,"unavailable":true})),
            }
        }
        Ok(rows)
    }
}

impl AgentControl {
    pub(in crate::agentctl::service::work) fn learning(
        &self,
        bot: &BotRecord,
        request: Value,
    ) -> R<Value> {
        let request: Request = serde_json::from_value(request)
            .map_err(|_| Fail::Tool("Invalid learning request.".into()))?;
        let target = Target::new(Path::new(&bot.folder), Scope::Bot, Some(&bot.id))?;
        let (name, digest) = match &request {
            Request::Memory | Request::Curate => {
                return self.learning_memory(bot, matches!(request, Request::Curate));
            }
            Request::Skills => {
                return Ok(json!({"skills":self.skills.relock().rows(&target,Some(self))?}));
            }
            Request::Toggle { name, digest, .. }
            | Request::Preview { name, digest }
            | Request::Delete { name, digest } => (name, digest),
        };
        let mut store = self.skills.relock();
        let skill = store.checked_skill(&target, name, digest)?;
        match request {
            Request::Preview { .. } => return Ok(skill.history.preview(&skill.content)),
            Request::Toggle { enabled, .. } => store.set_enabled(&target, name, &skill, enabled)?,
            Request::Delete { .. } => store.delete_skill(
                &target.folder,
                &skill.rel,
                &target.key(name),
                &skill.content,
                &skill.history,
            )?,
            _ => (),
        }
        Ok(Value::Null)
    }
}
// Never replace an entry created by another writer after the checks above.
fn move_entry(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        crate::sys::rename_no_replace(from, to)
    }
    #[cfg(unix)]
    {
        fs::hard_link(from, to)?;
        fs::remove_file(from).inspect_err(|_| {
            let _ = fs::remove_file(to);
        })
    }
}
