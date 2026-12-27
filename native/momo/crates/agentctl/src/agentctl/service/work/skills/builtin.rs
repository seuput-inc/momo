//! Read-only skills from the active Momo packs. Plugin discovery belongs to the launcher.
use super::{
    AgentControl, R, bot_files, fail,
    routing::{Document, Hint},
    valid_name,
};
use crate::relock::Relock;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::Read,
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

    pub(super) fn view(&self, reference: Option<&str>) -> R<String> {
        let mut view = self.summary();
        if let Some(name) = reference {
            let Some(text) = self.reference(name) else {
                return fail("Unknown or unreadable built-in skill reference.");
            };
            view["reference"] = json!(name);
            view["content"] = Value::String(text);
        } else {
            view["content"] = json!(&*self.text);
        }
        Ok(view.to_string())
    }

    // The active pack owns these exact names. Never resolve a caller's path
    // or include reference contents in the discovery and routing snapshot.
    fn reference(&self, name: &str) -> Option<String> {
        if self.pack != "interfaces"
            || self.name != "better-interface"
            || !matches!(name, "product-context.md" | "anti-slop.md" | "steering.md")
        {
            return None;
        }
        let root = self.location.parent()?.parent()?;
        let rel = format!("{}/references/{name}", self.name);
        let path = bot_files::inside(root, &rel).ok()?;
        #[cfg(windows)]
        let expected = root
            .canonicalize()
            .ok()?
            .join(&self.name)
            .join("references")
            .join(name);
        let mut options = fs::File::options();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        let file = options.open(&path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || crate::fs::disk::linked(&meta) {
            return None;
        }
        // Check the open handle too, rejecting hard links and swapped entries.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let entry = bot_files::inside(root, &rel)
                .ok()?
                .symlink_metadata()
                .ok()?;
            if meta.nlink() != 1 || !crate::fs::disk::same_entry(&meta, &entry, "", "") {
                return None;
            }
        }
        #[cfg(windows)]
        if crate::sys::file_identity(&file).ok()?.2 != 1
            || crate::sys::final_file_path(&file).ok()? != expected
        {
            return None;
        }
        let mut text = String::new();
        file.take(bot_files::FILE_MAX as u64 + 1)
            .read_to_string(&mut text)
            .ok()?;
        (text.len() <= bot_files::FILE_MAX).then_some(text)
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
