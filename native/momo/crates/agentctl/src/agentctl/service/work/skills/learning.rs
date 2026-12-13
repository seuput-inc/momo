//! Owner-only operations on a bot's own skills. Renaming the entry point keeps disabled
//! workflows out of both stock discovery and momo_skill, without rewriting instructions.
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

pub(super) fn disabled(name: &str) -> String {
    format!("{}.disabled", Scope::Bot.file(name))
}

struct Skill {
    rel: String,
    enabled: bool,
    content: String,
    history: History,
}

impl Store {
    fn owner_skill(&mut self, folder: &Path, id: &str, name: &str) -> R<Option<Skill>> {
        if !valid_name(name) {
            return fail("Invalid skill name.");
        }
        let active = Scope::Bot.file(name);
        let inactive = disabled(name);
        let (rel, enabled, content) = match (
            bot_files::read_text(folder, &active)?,
            bot_files::read_text(folder, &inactive)?,
        ) {
            (None, None) => return Ok(None),
            (Some(body), None) => (active, true, body),
            (None, Some(body)) => (inactive, false, body),
            (Some(_), Some(_)) => return fail("Both enabled and disabled versions exist."),
        };
        let history = self.load(&Scope::Bot.key(Some(id), folder, name), &content, false)?;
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
    ) -> R<()> {
        let path = bot_files::inside(folder, rel)?;
        if bot_files::read_text(folder, rel)?.as_deref() != Some(content) {
            return fail("Skill changed before deletion.");
        }
        fs::remove_file(&path).map_err(|e| Fail::other(e.to_string()))?;
        // Never recursively remove the user's scripts or references.
        let _ = fs::remove_dir(path.parent().expect("skill folder"));
        self.remove(key)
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
        let folder = Path::new(&bot.folder);
        if !bot_files::real_bot_folder(folder) {
            return fail("Select a local bot folder.");
        }
        let (name, digest) = match &request {
            Request::Memory | Request::Curate => {
                return self.learning_memory(bot, matches!(request, Request::Curate));
            }
            Request::Skills => {
                let mut store = self.skills.relock();
                let mut rows = Vec::new();
                for name in names(folder, Scope::Bot)? {
                    match store.owner_skill(folder, &bot.id, &name) {
                        Ok(Some(skill)) => {
                            rows.push(skill.history.owner_summary(&name, skill.enabled))
                        }
                        Ok(None) => (),
                        Err(_) => rows.push(json!({"name":name,"unavailable":true})),
                    }
                }
                return Ok(json!({"skills":rows}));
            }
            Request::Toggle { name, digest, .. }
            | Request::Preview { name, digest }
            | Request::Delete { name, digest } => (name, digest),
        };
        let mut store = self.skills.relock();
        let Some(skill) = store.owner_skill(folder, &bot.id, name)? else {
            return fail("Skill not found.");
        };
        if *digest != skill.history.digest() {
            return fail("Skill changed. Refresh before continuing.");
        }
        match request {
            Request::Preview { .. } => {
                return Ok(skill.history.preview(&skill.content));
            }
            Request::Toggle { enabled, .. } if enabled != skill.enabled => {
                let target = if enabled {
                    Scope::Bot.file(name)
                } else {
                    disabled(name)
                };
                let from = bot_files::inside(folder, &skill.rel)?;
                let to = bot_files::inside(folder, &target)?;
                move_entry(&from, &to).map_err(|e| Fail::other(e.to_string()))?;
            }
            Request::Delete { .. } => store.delete_skill(
                folder,
                &skill.rel,
                &Scope::Bot.key(Some(&bot.id), folder, name),
                &skill.content,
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
