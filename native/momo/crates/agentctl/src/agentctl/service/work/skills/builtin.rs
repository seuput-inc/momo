//! Read-only skills from the active Momo packs. Plugin discovery belongs to the launcher.
use super::{
    AgentControl, bot_files,
    routing::{Document, Hint},
    valid_name,
};
use crate::relock::Relock;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

type Packs = Vec<(&'static str, PathBuf)>;

#[derive(Default)]
pub(crate) struct Builtins {
    roots: OnceLock<Box<dyn Fn() -> Packs + Send + Sync>>,
    cache: Mutex<Snapshot>,
}

#[derive(Default)]
struct Snapshot {
    roots: Vec<(&'static str, PathBuf, SystemTime)>,
    skills: Arc<Vec<Skill>>,
}

pub(super) struct Skill {
    pub name: String,
    pub pack: &'static str,
    pub location: PathBuf,
    pub description: String,
    pub hidden: bool,
    pub text: Arc<str>,
    pub hint: Arc<Hint>,
}

impl Skill {
    pub fn summary(&self) -> Value {
        json!({"scope":"builtin","name":self.name,"pack":self.pack,"hidden":self.hidden})
    }
}

impl AgentControl {
    /// Only the host chooses pack directories. No tool or page accepts a read path.
    pub fn set_builtin_packs(&self, packs: impl Fn() -> Packs + Send + Sync + 'static) {
        let _ = self.builtin_skills.roots.set(Box::new(packs));
    }
}

impl Builtins {
    // Installed packs swap as a directory. Reuse the parsed snapshot until a
    // toggle changes the roots or a bundled/installed directory is replaced.
    pub(super) fn snapshot(&self) -> Arc<Vec<Skill>> {
        let Some(packs) = self.roots.get() else {
            return Arc::default();
        };
        let mut cache = self.cache.relock();
        let roots: Vec<_> = packs()
            .into_iter()
            .filter_map(|(pack, dir)| {
                if !dir.is_absolute()
                    || !bot_files::real_bot_folder(dir.parent()?)
                    || !bot_files::real_bot_folder(&dir)
                {
                    return None;
                }
                let modified = dir.symlink_metadata().ok()?.modified().ok()?;
                Some((pack, dir, modified))
            })
            .collect();
        if cache.roots != roots {
            let mut seen = HashSet::new();
            let mut skills = Vec::new();
            for (pack, folder, _) in &roots {
                let Ok(entries) = fs::read_dir(folder) else {
                    continue;
                };
                for entry in entries.flatten() {
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if !valid_name(&name) || seen.contains(&name) {
                        continue;
                    }
                    let file = format!("{name}/SKILL.md");
                    let Ok(Some(text)) = bot_files::read_text(folder, &file) else {
                        continue;
                    };
                    let doc = Document::parse(&text);
                    if doc.name.as_deref() != Some(name.as_str()) || doc.body.is_empty() {
                        continue;
                    }
                    seen.insert(name.clone());
                    skills.push(Skill {
                        pack,
                        location: folder.join(file),
                        hint: Arc::new(Hint::from_document(&name, &text, &doc, *pack != "skills")),
                        description: doc.description.unwrap_or_default(),
                        hidden: doc.manual,
                        text: text.into(),
                        name,
                    });
                }
            }
            skills.sort_by(|a, b| a.name.cmp(&b.name));
            *cache = Snapshot {
                roots,
                skills: Arc::new(skills),
            };
        }
        cache.skills.clone()
    }
}
