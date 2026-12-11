//! Bot coordinator policy, also compiled into the small CLI for Claude's PreToolUse hook.
use std::path::{Component, Path};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    pub refusal: String,
    pub file_tools: Vec<String>,
    discovery: Vec<String>,
    named_discovery: Vec<String>,
    read_commands: Vec<String>,
    cli_prefixes: Vec<String>,
}

pub fn policy() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../../../resources/gui-bridge/modes/bot-write-policy.json"
        ))
        .expect("bot write policy")
    })
}

/// Check the path the tool will use. Walk existing components, including link targets; a missing
/// suffix is valid for creates, but a dangling link is never treated as a new file.
pub fn inside(root: &Path, target: &str) -> bool {
    if target.is_empty() || target.starts_with('~') || target.contains("://") || !root.is_absolute()
    {
        return false;
    }
    let path = Path::new(target);
    let Ok(root_real) = root.canonicalize() else {
        return false;
    };
    let suffix = if path.is_absolute() {
        path.strip_prefix(root)
            .or_else(|_| path.strip_prefix(&root_real))
            .ok()
    } else {
        Some(path)
    };
    let Some(suffix) = suffix.filter(|s| !s.as_os_str().is_empty()) else {
        return false;
    };
    let mut current = root_real.clone();
    for part in suffix.components() {
        match part {
            Component::Normal(part) if !part.to_string_lossy().contains(':') => current.push(part),
            Component::CurDir => continue,
            _ => return false,
        }
        match current.symlink_metadata() {
            Ok(_) => match current.canonicalize() {
                Ok(real) if real.starts_with(&root_real) => current = real,
                _ => return false,
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    if let Ok(meta) = current.metadata()
        && meta.is_file()
    {
        #[cfg(unix)]
        if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
            return false;
        }
        #[cfg(windows)]
        if !std::fs::File::open(&current)
            .and_then(|file| winapi_util::file::information(&file))
            .is_ok_and(|info| info.number_of_links() == 1)
        {
            return false;
        }
    }
    current != root_real
}

pub fn short_command(command: &str) -> bool {
    let plain = command
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" /_-.	".contains(&b));
    if plain
        && command
            .split_ascii_whitespace()
            .next()
            .is_some_and(|cmd| policy().read_commands.iter().any(|read| read == cmd))
    {
        // dir /q and ls -la are queries. Refuse paths interpreted as device names
        // by redirection: no shell metacharacter is admitted above.
        return true;
    }
    policy().cli_prefixes.iter().any(|prefix| {
        command.trim().strip_prefix(prefix).is_some_and(|args| {
            policy().discovery.iter().any(|safe| safe == args)
                || policy().named_discovery.iter().any(|prefix| {
                    args.strip_prefix(prefix).is_some_and(|name| {
                        !name.is_empty()
                            && !name.starts_with('-')
                            && name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                    })
                })
        })
    })
}

/// An MCP server can run on another computer or use a different cwd. Its filesystem mutations
/// cannot be authorized by comparing the arguments with paths on this host.
pub fn mcp_writer(tool: &str) -> bool {
    tool.starts_with("mcp__")
        && policy()
            .file_tools
            .iter()
            .any(|name| tool.ends_with(&format!("_{name}")))
}

pub fn refuses(root: &Path, tool: &str, input: &Value) -> bool {
    let target = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|p| inside(root, p))
    };
    match tool {
        "write_file" => !target("path"),
        "Write" | "Edit" | "MultiEdit" => !target("file_path"),
        "NotebookEdit" => !target("notebook_path"),
        "Bash" | "PowerShell" | "run_command" => !input
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(short_command),
        "Agent" | "Task" => true,
        _ => mcp_writer(tool),
    }
}
