//! Standalone SKILL.md sources for the native hub. Stock's installSkillPackages
//! installs registry packages inside its own runtime. These documents must work
//! without that runtime, including in bot chats.
use super::{Fail, R, bot_files, fail, routing, scan, valid_name};
use crate::agentctl::journal::attachments::sha256_hex;
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
struct Entry {
    name: &'static str,
    group: &'static str,
    category: &'static str,
    source: &'static str,
}

const ENTRIES: &[Entry] = &[
    Entry {
        name: "frontend-design",
        group: "recommended",
        category: "design",
        source: "https://github.com/anthropics/skills/tree/main/skills/frontend-design",
    },
    Entry {
        name: "verification-before-completion",
        group: "recommended",
        category: "quality",
        source: "https://github.com/obra/superpowers/tree/main/skills/verification-before-completion",
    },
    Entry {
        name: "brand-guidelines",
        group: "official",
        category: "design",
        source: "https://github.com/anthropics/skills/tree/main/skills/brand-guidelines",
    },
    Entry {
        name: "web-design-guidelines",
        group: "official",
        category: "design",
        source: "https://github.com/vercel-labs/agent-skills/tree/main/skills/web-design-guidelines",
    },
    Entry {
        name: "receiving-code-review",
        group: "community",
        category: "quality",
        source: "https://github.com/obra/superpowers/tree/main/skills/receiving-code-review",
    },
    Entry {
        name: "find-skills",
        group: "community",
        category: "tools",
        source: "https://github.com/vercel-labs/skills/tree/main/skills/find-skills",
    },
];

pub(super) fn catalog(query: &str) -> Value {
    let needle = query.trim().to_lowercase();
    json!(
        ENTRIES
            .iter()
            .filter(|e| [e.name, e.group, e.category, e.source]
                .iter()
                .any(|s| s.contains(&needle)))
            .collect::<Vec<_>>()
    )
}

fn github(source: &str) -> R<String> {
    let source = source.trim_end_matches('/');
    let raw = source.starts_with("https://raw.githubusercontent.com/");
    let path = source
        .strip_prefix("https://github.com/")
        .or_else(|| source.strip_prefix("https://raw.githubusercontent.com/"))
        .unwrap_or(source);
    let mut parts = path.split('/').collect::<Vec<_>>();
    if let Some(repo) = parts.get_mut(1) {
        *repo = repo.trim_end_matches(".git");
    }
    if parts.iter().any(|p| {
        p.is_empty()
            || matches!(*p, "." | "..")
            || !p
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    }) {
        return fail("Invalid GitHub path.");
    }
    let target = match parts.as_slice() {
        [o, r, tail @ ..] if raw && tail.len() >= 2 && tail.last() == Some(&"SKILL.md") => {
            format!("{o}/{r}/{}", tail.join("/"))
        }
        [o, r] if !raw => format!("{o}/{r}/HEAD/SKILL.md"),
        [o, r, "tree", tail @ ..] if !raw && !tail.is_empty() => {
            format!("{o}/{r}/{}/SKILL.md", tail.join("/"))
        }
        [o, r, "blob", tail @ ..]
            if !raw && tail.len() >= 2 && tail.last() == Some(&"SKILL.md") =>
        {
            format!("{o}/{r}/{}", tail.join("/"))
        }
        _ => return fail("Use owner/repo, a GitHub skill folder or raw SKILL.md URL."),
    };
    Ok(format!("https://raw.githubusercontent.com/{target}"))
}

pub(super) struct Candidate {
    pub name: String,
    pub digest: String,
    pub content: String,
    pub review: scan::Report,
}

impl Candidate {
    pub fn parse(content: String) -> R<Self> {
        let doc = routing::Document::parse(&content);
        let Some(name) = doc.name.filter(|s| valid_name(s)) else {
            return fail("SKILL.md needs a valid name in its frontmatter.");
        };
        if content.len() > bot_files::FILE_MAX
            || content.contains('\0')
            || doc.body.is_empty()
            || doc.body == content.trim()
            || doc.description.is_none_or(|s| s.trim().is_empty())
        {
            return fail("Expected a description and instructions in SKILL.md.");
        }
        Ok(Self {
            name,
            digest: sha256_hex(content.as_bytes()),
            review: scan::scan(&content),
            content,
        })
    }

    pub fn preview(&self) -> Value {
        let lines = self.content.lines().map(str::to_owned).collect::<Vec<_>>();
        json!({"name":self.name,"digest":self.digest,"review":self.review,"content":scan::visible(&crate::redact::secret_lines(&lines).join("\n"))})
    }

    pub fn verify(&self, digest: &str, accept_warning: bool) -> R<()> {
        if digest != self.digest {
            return fail("Source changed. Scan again.");
        }
        match self.review.risk {
            scan::Risk::Danger => fail("Blocked by skill review."),
            scan::Risk::Warning if !accept_warning => {
                fail("Review the warnings before installing.")
            }
            _ => Ok(()),
        }
    }
}

fn local(path: PathBuf, base: Option<PathBuf>) -> R<String> {
    let file = if path.is_dir() {
        path.join("SKILL.md")
    } else {
        path
    };
    let Some(name) = file
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| s.ends_with(".md"))
    else {
        return fail("Select a Markdown file or skill directory.");
    };
    let folder = file
        .parent()
        .ok_or_else(|| Fail::Tool("Missing skill directory.".into()))?;
    if let Some(base) = base
        && (!folder
            .canonicalize()
            .is_ok_and(|path| path.starts_with(base))
            || name != "SKILL.md")
    {
        return fail("Choose a local SKILL.md in this workspace.");
    }
    bot_files::read_text(folder, name)?.ok_or_else(|| Fail::Tool("SKILL.md not found.".into()))
}

pub(super) async fn fetch(source: &str, base: Option<PathBuf>) -> R<Candidate> {
    let source = ENTRIES
        .iter()
        .find(|e| e.name == source)
        .map_or(source, |e| e.source);
    let path = PathBuf::from(source);
    let content = if path.is_absolute() || source.starts_with("~/") || source.starts_with("./") {
        tokio::task::spawn_blocking(move || {
            let path = if let Ok(tail) = path.strip_prefix("~") {
                bot_files::home_folder()
                    .ok_or_else(|| Fail::Tool("Missing home folder.".into()))?
                    .join(tail)
            } else if path.is_relative() {
                base.as_ref()
                    .ok_or_else(|| Fail::Tool("Choose an absolute path.".into()))?
                    .join(path)
            } else {
                path
            };
            let base = base
                .map(|p| Path::new(&p).canonicalize())
                .transpose()
                .map_err(|e| Fail::other(e.to_string()))?;
            local(path, base)
        })
        .await
        .map_err(|e| Fail::other(e.to_string()))??
    } else {
        let url = github(source)?;
        let response = crate::http::public_get(&url, bot_files::FILE_MAX)
            .await
            .map_err(|e| Fail::other(crate::http::describe(&e)))?;
        if response.status != 200 || response.url.as_str() != url {
            return fail(format!(
                "GitHub SKILL.md unavailable ({}).",
                response.status
            ));
        }
        String::from_utf8(response.body)
            .map_err(|_| Fail::Tool("SKILL.md must be UTF-8.".into()))?
    };
    Candidate::parse(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_and_url_forms_stay_on_raw_github() {
        for entry in ENTRIES {
            assert!(
                github(entry.source)
                    .unwrap()
                    .ends_with(&format!("/{}/SKILL.md", entry.name))
            );
        }
        assert_eq!(catalog("QUALITY").as_array().unwrap().len(), 2);
        assert_eq!(
            github("a/b").unwrap(),
            "https://raw.githubusercontent.com/a/b/HEAD/SKILL.md"
        );
        assert_eq!(github("a/b.git").unwrap(), github("a/b").unwrap());
        let raw = "https://raw.githubusercontent.com/a/b/dev/t/SKILL.md";
        assert_eq!(
            github(raw).unwrap(),
            github("https://github.com/a/b/tree/dev/t").unwrap()
        );
        for bad in [
            "https://github.com.evil/a/b",
            "https://github.com/a/b/tree/dev/..",
            "a/b?file",
            "owner/.git",
            "owner/...git",
            "https://github.com/owner/.git/tree/main",
            "https://raw.githubusercontent.com/owner/.git/main/SKILL.md",
            "https://raw.githubusercontent.com/a/b/main/file.txt",
        ] {
            assert!(github(bad).is_err());
        }
    }
}
