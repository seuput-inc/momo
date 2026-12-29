//! A bot as one local package file (Orca's `main/bots/sharing/bot-package-archive.ts` and the `bot.json` of
//! `shared/bots/bot-package.ts`, re-implemented for files on this computer only; Orca Cloud's share links stay out):
//! the owner exports a bot to a file and imports one, here or on another computer. The package is one JSON document:
//! its name, `SOUL.md`, its own skills (`skills/<name>/SKILL.md`, an older bot's `.omp/skills` too), its memory topic
//! files (`memory/<topic>.md`),
//! and its item settings. `MEMORY.md` (what it keeps about its owner), its
//! chats, items and history stay home, as in Orca's package; one whose text holds a credential is refused.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::super::fail::{R, fail};
use super::bot_files;
use crate::agentctl::journal::bots::BotRecord;

/// What a package file says it is.
pub const FORMAT: &str = "momo-bot";
pub const VERSION: u64 = 1;
/// The largest package read.
const PACKAGE_MAX: u64 = 4 * 1024 * 1024;
/// The most skills and memory topics one package carries, and each text's longest.
const SKILLS_MAX: usize = 24;
const TOPICS_MAX: usize = 64;
const TEXT_MAX: usize = 200_000;

/// One skill: its folder name and its `SKILL.md`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackageSkill {
    pub name: String,
    pub content: String,
}

/// One memory topic file: `memory/<topic>.md`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PackageTopic {
    pub topic: String,
    pub text: String,
}

/// A bot as a package file holds it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Package {
    pub format: String,
    pub version: u64,
    pub name: String,
    pub soul: Option<String>,
    pub skills: Vec<PackageSkill>,
    pub memory: Vec<PackageTopic>,
    pub stale_days: Option<f64>,
}

/// `path` inside `folder`, reached with no link or junction on the folder itself or any part of it below: an export
/// reads only the bot's own files, never one a link leads to elsewhere.
fn unlinked(folder: &Path, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(folder) else {
        return false;
    };
    if !bot_files::real_bot_folder(folder) {
        return false;
    }
    let mut at = folder.to_path_buf();
    rest.components().all(|part| {
        at.push(part);
        std::fs::symlink_metadata(&at).is_ok_and(|meta| !crate::fs::disk::linked(&meta))
    })
}

fn read_text(folder: &Path, path: &Path) -> Option<String> {
    if !unlinked(folder, path) {
        return None;
    }
    let file = bot_files::no_follow(std::fs::OpenOptions::new().read(true))
        .open(path)
        .ok()?;
    let mut bytes = Vec::new();
    file.take(TEXT_MAX as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= TEXT_MAX).then(|| String::from_utf8_lossy(&bytes).into_owned())
}

/// The names in `dir` that pass `keep`, sorted.
fn names(dir: &Path, keep: impl Fn(&Path) -> bool) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| keep(&entry.path()))
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// A skill or topic name: lowercase letters, digits, `-` and `_`, 1 to 64 of them.
fn part_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// The package of `bot`, read from its folder; refused when a text in it looks like it holds a credential.
pub fn export(bot: &BotRecord) -> R<Package> {
    let folder = Path::new(&bot.folder);
    // `skills/` first; a skill only an older bot's `.omp/skills` holds comes along too.
    let mut skills: Vec<PackageSkill> = Vec::new();
    for skills_dir in crate::paths::bot_skill_dirs(folder) {
        let skill_file = |path: &Path| {
            let file = path.join("SKILL.md");
            unlinked(folder, &file) && file.is_file()
        };
        for name in names(&skills_dir, skill_file) {
            if !part_name_ok(&name) || skills.iter().any(|skill| skill.name == name) {
                continue;
            }
            if let Some(content) = read_text(folder, &skills_dir.join(&name).join("SKILL.md")) {
                skills.push(PackageSkill { name, content });
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills.truncate(SKILLS_MAX);
    let memory_dir = folder.join("memory");
    let memory: Vec<PackageTopic> = names(&memory_dir, |path| {
        unlinked(folder, path) && path.is_file() && path.extension().is_some_and(|ext| ext == "md")
    })
    .into_iter()
    .filter_map(|file| {
        let topic = file.strip_suffix(".md")?.to_owned();
        part_name_ok(&topic).then_some(topic)
    })
    .take(TOPICS_MAX)
    .filter_map(|topic| {
        let text = read_text(folder, &memory_dir.join(format!("{topic}.md")))?;
        Some(PackageTopic { topic, text })
    })
    .collect();
    let package = Package {
        format: FORMAT.to_owned(),
        version: VERSION,
        name: bot.name.clone(),
        soul: read_text(folder, &folder.join("SOUL.md")),
        skills,
        memory,
        stale_days: bot.stale_days,
    };
    let texts = package
        .soul
        .iter()
        .map(|soul| ("SOUL.md".to_owned(), soul))
        .chain(
            package
                .skills
                .iter()
                .map(|skill| (format!("the skill {}", skill.name), &skill.content)),
        )
        .chain(
            package
                .memory
                .iter()
                .map(|topic| (format!("memory/{}.md", topic.topic), &topic.text)),
        );
    for (what, text) in texts {
        if secret_like(text) {
            return fail(format!(
                "{what} looks like it holds a credential: take it out, then export again."
            ));
        }
    }
    Ok(package)
}

/// Writes `package` to `file` (an absolute path the owner picked).
pub fn write(file: &str, package: &Package) -> R<()> {
    if !Path::new(file).is_absolute() {
        return fail("The package file must be an absolute path.");
    }
    let text = serde_json::to_string_pretty(package).unwrap_or_default();
    if let Err(error) = crate::agentctl::journal::write_text(Path::new(file), &text, None) {
        return fail(format!("Could not write {file}: {error}"));
    }
    Ok(())
}

/// Read only the open file granted by the picker. Bound the actual read even if the file grows.
pub fn read(file: std::fs::File) -> R<Package> {
    if !file.metadata().is_ok_and(|meta| meta.len() <= PACKAGE_MAX) {
        return fail("The selected bot package is too large or unavailable.");
    }
    let mut text = String::new();
    if file
        .take(PACKAGE_MAX + 1)
        .read_to_string(&mut text)
        .is_err()
        || text.len() as u64 > PACKAGE_MAX
    {
        return fail("Could not read the selected bot package (invalid text or too large).");
    }
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return fail("The selected file is no bot package.");
    };
    parse(value)
}

/// A package from a file or a paired computer, every part checked before anything is made of it.
pub fn parse(value: Value) -> R<Package> {
    if value.get("format").and_then(Value::as_str) != Some(FORMAT) {
        return fail("The selected file is no bot package.");
    }
    if value
        .get("version")
        .and_then(Value::as_u64)
        .is_none_or(|version| version > VERSION)
    {
        return fail("This bot package is from a newer Momo: update Momo, then import it.");
    }
    let Ok(package) = serde_json::from_value::<Package>(value) else {
        return fail("The selected file is no bot package.");
    };
    let name = package.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return fail("The package's bot has no usable name.");
    }
    if package.skills.len() > SKILLS_MAX || package.memory.len() > TOPICS_MAX {
        return fail("The package holds more skills or memory files than a bot takes.");
    }
    let parts_ok = package
        .skills
        .iter()
        .all(|skill| part_name_ok(&skill.name) && skill.content.len() <= TEXT_MAX)
        && package
            .memory
            .iter()
            .all(|topic| part_name_ok(&topic.topic) && topic.text.len() <= TEXT_MAX)
        && package
            .soul
            .as_ref()
            .is_none_or(|soul| soul.len() <= TEXT_MAX);
    if !parts_ok {
        return fail("The package holds a part with a bad name or too much text.");
    }
    Ok(package)
}

/// Writes what a new bot takes from `package` into its folder: its soul and skills (`bot_files::seed`, which checks
/// them before anything is written) and its memory topics.
pub fn seed(folder: &Path, name: &str, package: &Package) -> R<()> {
    let skills: Vec<Value> = package
        .skills
        .iter()
        .map(|skill| json!({ "name": skill.name, "content": skill.content }))
        .collect();
    bot_files::seed(folder, name, None, package.soul.as_deref(), &skills)?;
    for topic in &package.memory {
        bot_files::file_request(
            folder,
            &json!({ "file": format!("memory/{}.md", topic.topic), "content": topic.text }),
        )?;
    }
    Ok(())
}

/// A token's prefixes, its shortest run after them, which bytes the run takes, and whether the prefix is any case.
type Shape<'a> = (&'a [&'a str], usize, &'a dyn Fn(u8) -> bool, bool);

/// Whether `text` holds a token or key in a shape Orca's `containsSecretLike` redacts: GitHub, GitLab, OpenAI-style,
/// Slack and AWS keys, a bearer token, a private key block, or a URL with a user and password.
pub(super) fn secret_like(text: &str) -> bool {
    let token = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let dashed = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'-';
    let slack = |c: u8| c.is_ascii_alphanumeric() || c == b'-';
    let aws = |c: u8| c.is_ascii_digit() || c.is_ascii_uppercase();
    let bearer = |c: u8| c.is_ascii_alphanumeric() || b"._~+/-".contains(&c);
    let shapes: [Shape<'_>; 7] = [
        (&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"], 20, &token, false),
        (&["github_pat_"], 20, &token, false),
        (&["glpat-"], 20, &dashed, false),
        (&["sk-"], 20, &dashed, false),
        (
            &["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"],
            10,
            &slack,
            false,
        ),
        (&["AKIA"], 16, &aws, false),
        (&["bearer "], 20, &bearer, true),
    ];
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    for (prefixes, min, allowed, any_case) in shapes {
        let haystack = if any_case { lower.as_str() } else { text };
        for prefix in prefixes {
            for (at, _) in haystack.match_indices(prefix) {
                if at > 0 && token(bytes[at - 1]) {
                    continue;
                }
                let run = bytes[at + prefix.len()..]
                    .iter()
                    .take_while(|c| allowed(**c))
                    .count();
                if run >= min {
                    return true;
                }
            }
        }
    }
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return true;
    }
    // `user:password@host`.
    text.split_whitespace().any(|word| {
        let after = word.split_once("://").map_or(word, |(_, rest)| rest);
        let authority = after.split('/').next().unwrap_or("");
        authority
            .rsplit_once('@')
            .is_some_and(|(user, host)| user.contains(':') && !host.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_bot_package_ignores_retired_settings() {
        let old = json!({"format":FORMAT,"version":VERSION,"name":"Ada","lookAround":{"on":true,"every":"old"},"look_around":false,"tidy":false,"quiet":["done"]});
        let mut file = tempfile::tempfile().unwrap();
        use std::io::{Seek, Write};
        file.write_all(old.to_string().as_bytes()).unwrap();
        file.rewind().unwrap();
        let loaded = read(file).unwrap();
        assert_eq!(loaded.name, "Ada");
        let exported = serde_json::to_value(loaded).unwrap();
        for key in ["lookAround", "look_around", "tidy", "quiet"] {
            assert!(exported.get(key).is_none());
        }
    }

    #[test]
    fn an_export_leaves_out_linked_skills_folders_and_files() {
        let dir = crate::fs::disk::make_temp_dir("momo-bot-package-").unwrap();
        let folder = dir.join("bot");
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(folder.join("skills/own")).unwrap();
        std::fs::write(folder.join("skills/own/SKILL.md"), "# Own").unwrap();
        std::fs::create_dir_all(elsewhere.join("outside")).unwrap();
        std::fs::write(elsewhere.join("outside/SKILL.md"), "# Outside").unwrap();
        std::fs::write(elsewhere.join("soul.md"), "# Outside soul").unwrap();
        let linked_dir = crate::fs::disk::test_symlink(&elsewhere, &folder.join(".omp"));
        let linked_skill = crate::fs::disk::test_symlink(
            &elsewhere.join("outside"),
            &folder.join("skills/outside"),
        );
        std::fs::create_dir_all(folder.join("skills/file")).unwrap();
        let linked_file =
            crate::fs::disk::test_symlink(
                &elsewhere.join("outside/SKILL.md"),
                &folder.join("skills/file/SKILL.md"),
            ) && crate::fs::disk::test_symlink(&elsewhere.join("soul.md"), &folder.join("SOUL.md"));
        let bot = BotRecord {
            name: "Ada".into(),
            folder: folder.to_string_lossy().into_owned(),
            ..BotRecord::default()
        };
        // The bot's folder itself a link to the real one: nothing is read through it.
        let link = dir.join("link");
        if crate::fs::disk::test_symlink(&folder, &link) {
            // Also named with a trailing separator, which `lstat` would follow.
            let slash = format!("{}{}", link.display(), std::path::MAIN_SEPARATOR);
            for named in [link.to_string_lossy().into_owned(), slash] {
                let package = export(&BotRecord {
                    folder: named,
                    ..bot.clone()
                })
                .unwrap();
                assert!(package.skills.is_empty() && package.memory.is_empty());
                assert_eq!(package.soul, None);
            }
        }
        let package = export(&bot).unwrap();
        let names: Vec<&str> = package
            .skills
            .iter()
            .map(|skill| skill.name.as_str())
            .collect();
        assert_eq!(names, ["own"], "{linked_dir} {linked_skill} {linked_file}");
        assert_eq!(package.soul, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
