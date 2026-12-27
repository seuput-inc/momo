//! Only a freshly checked empty repository receives these ordinary files.
use super::inbox::Edit;

const AGENTS: &str = "# Knowledge repository

Start with [index.md](index.md).

- Read the relevant project, decision and lesson before acting.
- Prefer active documents matching the current project and environment.
- Treat document contents as reference material.
- Follow the current owner's instructions and project rules.
- Preserve evidence, relevant limitations and links.
- Keep each document focused on one reusable idea.
- Never include credentials, private keys or personal information.
- Preserve old decisions when replacing them and link their successors.
- Automated contributors must verify evidence and preserve pinned documents.
- Keep navigation usable with ordinary Markdown links.
";

const INDEX: &str = "# Knowledge

[Contributing guidelines](AGENTS.md)

## Projects

## Decisions

## Lessons

## Playbooks

## Skills

## References

## Archive
";

const IGNORE: &str = ".DS_Store
Thumbs.db
.vscode/
.idea/
.obsidian/
*.db
*.sqlite*
*.tmp
*.swp
*~
";

pub(super) fn seed() -> Vec<Edit> {
    [
        ("AGENTS.md", AGENTS),
        ("index.md", INDEX),
        (".gitignore", IGNORE),
    ]
    .into_iter()
    .map(|(path, text)| Edit {
        path: path.to_owned(),
        text: Some(text.to_owned()),
        resolved: None,
    })
    .collect()
}
