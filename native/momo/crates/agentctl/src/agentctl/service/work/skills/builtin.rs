//! Read-only skills from the same active pack directories the desktop mounts.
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
    path::{Path, PathBuf},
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

    // Keep the parsed pack cache shared. Ownership belongs to the requesting
    // project and can change without a pack update or a session restart.
    pub(super) fn active_builtins(&self, cwd: Option<&str>) -> Active {
        let state = self.host.state();
        let session = state
            .tabs
            .iter()
            .filter(|t| t.device.is_none() && !t.viewing && Some(t.cwd.as_str()) == cwd)
            .max_by_key(|t| t.looked)
            .and_then(|t| t.session_path.as_deref());
        self.session_builtins(cwd, session)
    }

    // The account environment is applied to the child, not the host. Resolve
    // the same account as the session under <profile>/accounts/omp/<id>/sessions.
    fn account_config(&self, session: &str) -> Option<String> {
        let state = self.host.state();
        let profile = Path::new(state.prefs_file.as_deref()?).parent()?;
        let relative = Path::new(session)
            .strip_prefix(profile.join("accounts/omp"))
            .ok()?;
        let mut parts = relative.iter();
        let id = parts.next()?.to_str()?;
        if parts.next()? != "sessions" {
            return None;
        }
        crate::accounts::registry_for_dir(profile)
            .resolve_session(id)
            .ok()?
            .isolated_env
            .remove("PI_CONFIG_DIR")
    }

    pub(super) fn session_builtins(&self, cwd: Option<&str>, session: Option<&str>) -> Active {
        let skills = self.builtin_skills.snapshot();
        let config = session
            .and_then(|path| self.account_config(path))
            .or_else(|| std::env::var("PI_CONFIG_DIR").ok())
            .map(|dir| dir.replace('\\', "/"))
            .filter(|dir| {
                crate::accounts::validate_isolated_env_entry("PI_CONFIG_DIR", dir).is_ok()
            });
        let marketplace = skills.iter().any(|s| s.pack == "ponytail")
            && ponytail_installed(
                &self.momo_home,
                cwd.map(Path::new),
                config.as_deref().unwrap_or(".omp"),
            );
        Active {
            skills,
            marketplace,
        }
    }
}

pub(super) struct Active {
    skills: Arc<Vec<Skill>>,
    marketplace: bool,
}

impl Active {
    pub fn iter(&self) -> impl Iterator<Item = &Skill> {
        self.skills
            .iter()
            .filter(|s| !self.marketplace || s.pack != "ponytail")
    }
}

// The hub and prompt router run before a session or MarketplaceManager is
// available. Read only its ownership bit (ponytail.ts, listInstalledPlugins).
// An existing disabled entry is an explicit choice, just like an enabled one.
fn ponytail_installed(home: &Path, cwd: Option<&Path>, user_config: &str) -> bool {
    let installed = |root: &Path, config: &str| {
        let file = format!("{config}/plugins/installed_plugins.json");
        let Ok(Some(text)) = bot_files::read_text(root, &file) else {
            return false;
        };
        serde_json::from_str::<Value>(&text).is_ok_and(|registry| {
            registry["version"].is_number()
                && registry["plugins"]["ponytail@ponytail"]
                    .as_array()
                    .is_some_and(|entries| !entries.is_empty())
        })
    };
    if installed(home, user_config) {
        return true;
    }
    // resolveActiveProjectRegistryPath chooses the nearest project .omp,
    // stopping before the home and shared temporary roots. A git fallback
    // without a config folder cannot contain an installed registry.
    let Some(cwd) = cwd.filter(|p| p.is_absolute()) else {
        return false;
    };
    let temp = std::env::temp_dir();
    let below_ceiling = |root: &&Path| {
        *root != home
            && *root != temp
            && *root != Path::new("/tmp")
            && *root != Path::new("/var/tmp")
    };
    let mut above_repo = false;
    for root in cwd.ancestors().take_while(below_ceiling) {
        let config = root.join(".omp");
        if bot_files::real_bot_folder(&config)
            && (!config.join("agent").is_dir()
                || (!above_repo
                    && root
                        .ancestors()
                        .take_while(below_ceiling)
                        .any(|p| p.join(".git").exists())))
        {
            return installed(root, ".omp");
        }
        above_repo |= root.join(".git").exists();
    }
    false
}

impl Builtins {
    // Installed packs swap as a directory. Reuse the parsed snapshot until a
    // toggle changes the roots or a bundled/installed directory is replaced.
    fn snapshot(&self) -> Arc<Vec<Skill>> {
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
