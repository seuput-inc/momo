//! Bot coordinator policy, also compiled into the small CLI for Claude's PreToolUse hook.
use std::path::{Component, Path};
use std::sync::OnceLock;

use super::shell_commands::{ShellCommand, matches_command, plain_words, read_only_command};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    pub refusal: String,
    pub file_tools: Vec<String>,
    discovery: Vec<String>,
    queries: Vec<ShellCommand>,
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

/// Only named queries may be chained. A write, an empty segment or any other shell syntax
/// refuses the entire command before a prefix can run.
pub fn discovery_command(command: &str) -> bool {
    !command.contains(['\r', '\n'])
        && !(cfg!(windows) && command.contains('\''))
        && command
            .split("&&")
            .flat_map(|part| part.split('|'))
            .all(|part| {
                let cmd = part.trim();
                read_only_command(cmd) || short_command(cmd)
            })
}

/// Only git's directory selector is admitted before a coordinator subcommand.
fn git_directory(words: &mut Vec<String>) -> Option<String> {
    if matches!(words.as_slice(), [git, opt, dir, ..] if git == "git" && opt == "-C" && !dir.is_empty() && !dir.starts_with('-'))
    {
        return words.drain(1..3).nth(1);
    }
    None
}

fn short_command(command: &str) -> bool {
    let policy = policy();
    if let Some(args) = policy
        .cli_prefixes
        .iter()
        .find_map(|prefix| command.strip_prefix(prefix))
    {
        return policy.discovery.iter().any(|safe| safe == args)
            || policy.named_discovery.iter().any(|prefix| {
                args.strip_prefix(prefix).and_then(plain_words).is_some_and(|words| {
                    matches!(words.as_slice(), [name] if !name.is_empty() && !name.starts_with('-'))
                })
            })
            || plain_words(&format!("momo {args}"))
                .is_some_and(|words| matches_command(&words, &policy.queries));
    }
    let Some(mut words) = plain_words(command) else {
        return false;
    };
    git_directory(&mut words);
    // git log -3 / -n3 and head or tail -3 / -n3 mean the same count as -n 3.
    if matches!(words.first().map(String::as_str), Some("head" | "tail"))
        || matches!(words.as_slice(), [git, log, ..] if git == "git" && log == "log")
    {
        for word in words.iter_mut().take_while(|w| w.as_str() != "--") {
            if let Some(count) = word.strip_prefix("-n").or_else(|| word.strip_prefix('-'))
                && !count.is_empty()
                && count.bytes().all(|b| b.is_ascii_digit())
            {
                *word = format!("-n={count}");
            }
        }
    }
    matches_command(&words, &policy.queries)
        || (words
            .first()
            .is_some_and(|cmd| policy.read_commands.contains(cmd))
            && command
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" /_-.\t".contains(&b)))
}

fn inspect(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = std::process::Command::new("git");
    for (name, _) in std::env::vars_os()
        .filter(|(k, _)| k.to_string_lossy().to_ascii_uppercase().starts_with("GIT_"))
    {
        cmd.env_remove(name);
    }
    cmd.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-C"])
        .arg(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|result| result.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
}

/// Git's own non-force remove permits detached worktrees and silently deletes ignored files.
/// Verify the named worktree belongs to this command's repository and has no local-only work.
fn clean_linked_worktree(cwd: &Path, target: &str) -> bool {
    let Ok(path) = cwd.join(target).canonicalize() else {
        return false;
    };
    if !path
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
    {
        return false;
    }
    if !inspect(cwd, &["worktree", "list", "--porcelain", "-z"]).is_some_and(|list| {
        list.split('\0')
            .filter_map(|line| line.strip_prefix("worktree "))
            .any(|wt| Path::new(wt).canonicalize().is_ok_and(|p| p == path))
    }) {
        return false;
    }
    let Some(status) = inspect(
        &path,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=normal",
            "--ignored=matching",
            "--ignore-submodules=none",
        ],
    ) else {
        return false;
    };
    let mut attached = false;
    for entry in status.split('\0').filter(|line| !line.is_empty()) {
        if let Some(branch) = entry.strip_prefix("# branch.head ") {
            attached = !branch.starts_with('(')
                && !branch.eq_ignore_ascii_case("dev")
                && !branch.eq_ignore_ascii_case("main");
        } else if !entry.starts_with("# ") {
            return false;
        }
    }
    attached
}

fn cleanup_command(command: &str, cwd: &Path) -> bool {
    let Some(mut words) = plain_words(command) else {
        return false;
    };
    let dir = git_directory(&mut words).map_or_else(|| cwd.to_owned(), |dir| cwd.join(dir));
    let [git, group, action, target] = words.as_slice() else {
        return false;
    };
    if git != "git" || target.is_empty() || target.starts_with('-') {
        return false;
    }
    match (group.as_str(), action.as_str()) {
        ("branch", "-d") => {
            !target.eq_ignore_ascii_case("dev")
                && !target.eq_ignore_ascii_case("main")
                && inspect(
                    &dir,
                    &[
                        "merge-base",
                        "--is-ancestor",
                        &format!("refs/heads/{target}"),
                        "HEAD",
                    ],
                )
                .is_some()
        }
        ("worktree", "remove") => clean_linked_worktree(&dir, target),
        _ => false,
    }
}

pub fn coordinator_command(
    command: &str,
    cwd: &Path,
    input: &Value,
    cwd_key: Option<&str>,
) -> bool {
    if discovery_command(command) {
        return true;
    }
    // Check the destination relative to the directory the shell will actually use. A
    // shell with a separate environment could select a different repository.
    let mut effective = cwd.to_owned();
    if let Some(params) = input.as_object() {
        for (key, value) in params {
            if Some(key.as_str()) == cwd_key {
                let Some(dir) = value.as_str().filter(|s| !s.is_empty()) else {
                    return false;
                };
                effective = cwd.join(dir);
            } else if matches!(
                key.to_ascii_lowercase().replace('_', "").as_str(),
                "cwd" | "workdir" | "workingdirectory" | "env" | "environment" | "shell"
            ) {
                return false;
            }
        }
    }
    if !effective.is_absolute() || (cfg!(windows) && command.contains('\'')) {
        return false;
    }
    !command.contains(['\n', '\r'])
        && command
            .split("&&")
            .all(|step| discovery_command(step) || cleanup_command(step, &effective))
}

/// ACP also displays this spelling with an "MCP Tool " prefix. Match the complete tool
/// identity: a server whose name only starts with "momo" is still an external server.
pub fn momo_tool(title: &str) -> bool {
    let title = title.strip_prefix("MCP Tool ").unwrap_or(title);
    let name = title.strip_prefix("mcp__momo__").unwrap_or(title);
    name.strip_prefix("momo_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

pub fn file_writer_name(name: &str) -> bool {
    policy().file_tools.iter().any(|w| {
        name == w
            || name
                .strip_suffix(w)
                .is_some_and(|prefix| prefix.ends_with('_'))
    })
}

/// An MCP server can run on another computer or use a different cwd. Its filesystem mutations
/// cannot be authorized by comparing the arguments with paths on this host.
pub fn mcp_writer(tool: &str) -> bool {
    !momo_tool(tool)
        && tool
            .strip_prefix("MCP Tool ")
            .unwrap_or(tool)
            .starts_with("mcp__")
        && file_writer_name(tool)
}

pub fn refuses(root: &Path, cwd: &Path, tool: &str, input: &Value) -> bool {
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
            .is_some_and(|cmd| {
                coordinator_command(cmd, cwd, input, (tool == "run_command").then_some("cwd"))
            }),
        "Agent" | "Task" => true,
        _ => mcp_writer(tool),
    }
}
