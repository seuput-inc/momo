//! Runtime tool-call guard for non-OMP Autopilot sessions (mirrors `resources/gui-bridge/modes/autopilot-guard-core.ts`).
//!
//! Enforces Autopilot's hard limits and ship level (`local` / `push` / `release`) directly in `momo-core` before any
//! tool runs on Direct API sessions (and provides the same rules for unit tests and policy checks). CLI backends
//! enforce these rules through `standing_instructions`, `AutopilotApprover`, and the post-cycle git audit (`audit.rs`).

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Effective shipping scope for an Autopilot turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutopilotShipLevel {
    Local,
    Push,
    Release,
}

/// Runtime tool guard attached to a non-OMP Autopilot turn (`TurnInput.autopilot_guard`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutopilotToolGuard {
    /// Worktree root the run is restricted to.
    pub root: String,
    /// `"parent"` or `"child"`. Children never push, tag, or release.
    pub role: String,
    pub ship_level: AutopilotShipLevel,
    /// Whether a release scope is explicitly open for this turn (`due` or verified user request).
    pub release_open: bool,
    pub remote: String,
    pub default_branch: String,
}

const FILE_WRITE_TOOLS: &[&str] = &[
    "write",
    "write_file",
    "edit",
    "edit_file",
    "ast_edit",
    "apply_patch",
    "create_file",
    "delete_file",
    "remove_file",
    "notebook",
    "lsp",
];

const SHELL_TOOLS: &[&str] = &["bash", "run_command", "shell", "exec", "execute_command"];

const PATH_KEYS: &[&str] = &[
    "path",
    "file",
    "file_path",
    "filePath",
    "notebook_path",
    "notebookPath",
    "target",
    "dest",
    "destination",
];

impl AutopilotToolGuard {
    /// Returns `Some(reason)` when `tool_name` with `input` violates Autopilot's hard limits or ship policy.
    pub fn tool_refusal(&self, tool_name: &str, input: &Value) -> Option<String> {
        let lower = tool_name.to_ascii_lowercase();
        if lower.starts_with("agent_desktop_") || lower.starts_with("computer") {
            return Some(
                "Blocked by autopilot: desktop control needs a person to confirm its actions, and an Autopilot run has none."
                    .to_owned(),
            );
        }
        match lower.as_str() {
            "eval" | "debug" => {
                return Some(format!(
                    "Blocked by autopilot: {tool_name} can run code that bypasses the guard."
                ));
            }
            "ssh" => {
                return Some("Blocked by autopilot: ssh reaches outside the worktree.".to_owned());
            }
            "ask" | "ask_user" | "ask_question" => {
                return Some(
                    "Blocked by autopilot: you never ask the user; decide yourself and state the assumption."
                        .to_owned(),
                );
            }
            _ => {}
        }

        if SHELL_TOOLS.contains(&lower.as_str()) {
            let cmd = input
                .get("command")
                .or_else(|| input.get("cmd"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(reason) = self.check_shell(cmd) {
                return Some(format!("Blocked by autopilot: {reason}"));
            }
            if let Some(cwd) = input.get("cwd").and_then(Value::as_str)
                && !is_inside_root(cwd, &self.root)
            {
                return Some(format!(
                    "Blocked by autopilot: command cwd `{cwd}` is outside the worktree `{}`.",
                    self.root
                ));
            }
            return None;
        }

        if FILE_WRITE_TOOLS.contains(&lower.as_str()) {
            // Read-only LSP actions pass.
            if lower == "lsp"
                && let Some(action) = input.get("action").and_then(Value::as_str)
                && matches!(
                    action,
                    "hover" | "definition" | "references" | "diagnostics" | "symbols" | "status"
                )
            {
                return None;
            }
            for path in collect_paths(input) {
                if let Some(reason) = check_write_path(&path, &self.root) {
                    return Some(format!("Blocked by autopilot: {reason}"));
                }
            }
        }

        None
    }

    fn allows_release_commands(&self) -> bool {
        self.role == "parent"
            && (self.ship_level == AutopilotShipLevel::Release || self.release_open)
    }

    /// Checks a shell command line (splitting on `;`, `&&`, `||`, `|`, `\n`) against destructive git,
    /// publish/release bans, and the run's ship level.
    pub fn check_shell(&self, command: &str) -> Option<String> {
        for segment in split_shell_segments(command) {
            let tokens = tokenize_shell(&segment);
            if tokens.is_empty() {
                continue;
            }
            let Some(reason) = self.check_segment(&tokens) else {
                continue;
            };
            return Some(reason);
        }
        None
    }

    fn check_segment(&self, raw_tokens: &[String]) -> Option<String> {
        // Skip leading env assignments (FOO=bar) and common wrappers (env, command, timeout, sudo).
        let mut idx = 0;
        while idx < raw_tokens.len() {
            let tok = raw_tokens[idx].as_str();
            if tok.contains('=') && !tok.starts_with('-') && !tok.contains('/') {
                idx += 1;
                continue;
            }
            if matches!(tok, "env" | "command" | "nohup" | "nice") {
                idx += 1;
                continue;
            }
            break;
        }
        let tokens = &raw_tokens[idx..];
        let first = tokens.first()?.as_str();
        let bin = Path::new(first)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(first);

        match bin {
            "git" => self.check_git(&tokens[1..]),
            "gh" => self.check_gh(&tokens[1..]),
            "npm" | "pnpm" | "yarn" | "bun" => {
                if tokens.iter().skip(1).any(|t| t == "publish") {
                    return Some(format!(
                        "{bin} publish is forbidden; CI publishes releases."
                    ));
                }
                if tokens
                    .iter()
                    .skip(1)
                    .any(|t| matches!(t.as_str(), "-g" | "--global"))
                    && tokens
                        .iter()
                        .skip(1)
                        .any(|t| matches!(t.as_str(), "install" | "add" | "i"))
                {
                    return Some("global package installs are forbidden.".to_owned());
                }
                None
            }
            "cargo" => {
                if tokens.get(1).map(String::as_str) == Some("publish") {
                    return Some("cargo publish is forbidden; CI publishes releases.".to_owned());
                }
                None
            }
            "twine" | "poetry" | "flit" | "maturin" => {
                if tokens
                    .iter()
                    .skip(1)
                    .any(|t| matches!(t.as_str(), "upload" | "publish"))
                {
                    return Some(format!(
                        "{bin} publish/upload is forbidden; CI publishes releases."
                    ));
                }
                None
            }
            "rm" => {
                for arg in &tokens[1..] {
                    if arg.starts_with('-') {
                        continue;
                    }
                    if let Some(reason) = check_write_path(arg, &self.root) {
                        return Some(reason);
                    }
                }
                None
            }
            _ => None,
        }
    }

    fn check_git(&self, args: &[String]) -> Option<String> {
        // Parse git global options before the subcommand.
        let mut i = 0;
        let mut git_cwd: Option<&str> = None;
        while i < args.len() {
            let arg = args[i].as_str();
            if arg == "-C" {
                if let Some(dir) = args.get(i + 1) {
                    git_cwd = Some(dir.as_str());
                }
                i += 2;
                continue;
            }
            if let Some(dir) = arg.strip_prefix("-C")
                && !dir.is_empty()
            {
                git_cwd = Some(dir);
                i += 1;
                continue;
            }
            if matches!(arg, "-c" | "--git-dir" | "--work-tree" | "--namespace") {
                i += 2;
                continue;
            }
            if arg.starts_with('-') {
                i += 1;
                continue;
            }
            break;
        }
        if let Some(dir) = git_cwd
            && !is_inside_root(dir, &self.root)
        {
            return Some(format!(
                "git -C `{dir}` targets a directory outside the worktree `{}`.",
                self.root
            ));
        }

        let sub = args.get(i)?.as_str();
        let rest = &args[i + 1..];

        match sub {
            "reset" => Some("git reset is forbidden by autopilot hard limits.".to_owned()),
            "clean" => Some("git clean is forbidden by autopilot hard limits.".to_owned()),
            "rebase" => Some("git rebase is forbidden by autopilot hard limits.".to_owned()),
            "filter-branch" | "filter-repo" => {
                Some("history rewriting is forbidden by autopilot hard limits.".to_owned())
            }
            "config" => {
                // Allow read-only queries (`--get`, `--list`, `-l`).
                let read_only = rest.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "--get" | "--get-all" | "--list" | "-l" | "--show-origin"
                    )
                });
                if read_only {
                    None
                } else {
                    Some("git config writes are forbidden by autopilot hard limits.".to_owned())
                }
            }
            "remote" => {
                let action = rest.first().map(String::as_str).unwrap_or("");
                if action.is_empty() || matches!(action, "-v" | "--verbose" | "show" | "get-url") {
                    None
                } else {
                    Some(format!(
                        "git remote {action} is forbidden by autopilot hard limits."
                    ))
                }
            }
            "commit" => {
                if rest.iter().any(|a| a == "--amend") {
                    Some("git commit --amend is forbidden by autopilot hard limits.".to_owned())
                } else {
                    None
                }
            }
            "stash" => {
                if rest
                    .first()
                    .is_some_and(|a| matches!(a.as_str(), "drop" | "clear"))
                {
                    Some("git stash drop/clear is forbidden by autopilot hard limits.".to_owned())
                } else {
                    None
                }
            }
            "reflog" => {
                if rest
                    .iter()
                    .any(|a| matches!(a.as_str(), "expire" | "delete"))
                {
                    Some(
                        "git reflog expire/delete is forbidden by autopilot hard limits."
                            .to_owned(),
                    )
                } else {
                    None
                }
            }
            "gc" => {
                if rest.iter().any(|a| a.starts_with("--prune")) {
                    Some("git gc --prune is forbidden by autopilot hard limits.".to_owned())
                } else {
                    None
                }
            }
            "branch" => {
                if rest.iter().any(|a| {
                    matches!(
                        a.as_str(),
                        "-d" | "-D" | "--delete" | "-m" | "-M" | "--move" | "-f" | "--force"
                    )
                }) {
                    Some(
                        "deleting, moving, or force-updating branches is forbidden by autopilot hard limits."
                            .to_owned(),
                    )
                } else {
                    None
                }
            }
            "tag" => {
                if rest
                    .iter()
                    .any(|a| matches!(a.as_str(), "-d" | "--delete" | "-f" | "--force"))
                {
                    return Some(
                        "deleting or force-moving tags is forbidden by autopilot hard limits."
                            .to_owned(),
                    );
                }
                // Read-only listing (`git tag`, `git tag -l`, `git tag --list`) is always allowed.
                let is_list = rest.is_empty()
                    || rest.iter().any(|a| {
                        matches!(
                            a.as_str(),
                            "-l" | "--list" | "-n" | "--sort" | "--contains" | "--merged"
                        ) || a.starts_with("--sort=")
                            || a.starts_with("--list")
                    });
                if is_list {
                    return None;
                }
                if !self.allows_release_commands() {
                    return Some(
                        "creating tags is only allowed during a due release cycle.".to_owned(),
                    );
                }
                None
            }
            "push" => self.check_git_push(rest),
            "checkout" => {
                if rest
                    .iter()
                    .any(|a| a == "--" || a == "-f" || a == "--force")
                {
                    Some(
                        "git checkout discarding working-tree changes is forbidden by autopilot hard limits."
                            .to_owned(),
                    )
                } else {
                    None
                }
            }
            "restore" => {
                // Allow `git restore --staged` (unstaging only); block discarding worktree changes.
                let staged_only = rest.iter().any(|a| a == "--staged" || a == "-S")
                    && !rest.iter().any(|a| a == "--worktree" || a == "-W");
                if staged_only {
                    None
                } else {
                    Some(
                        "git restore over working-tree changes is forbidden by autopilot hard limits."
                            .to_owned(),
                    )
                }
            }
            _ => None,
        }
    }

    fn check_git_push(&self, rest: &[String]) -> Option<String> {
        for arg in rest {
            if matches!(
                arg.as_str(),
                "-f" | "--force"
                    | "--force-with-lease"
                    | "--delete"
                    | "-d"
                    | "--mirror"
                    | "--prune"
            ) || arg.starts_with("--force-with-lease=")
                || arg.starts_with('+')
                || arg.starts_with(':')
            {
                return Some(
                    "force push, delete push, and +refspec push are forbidden by autopilot hard limits."
                        .to_owned(),
                );
            }
        }
        if !self.allows_release_commands() {
            return Some(match self.ship_level {
                AutopilotShipLevel::Local => {
                    "git push is blocked (ship level is local/commit-only).".to_owned()
                }
                AutopilotShipLevel::Push => {
                    "git push is handled by Momo's runtime after a green cycle, never by the agent."
                        .to_owned()
                }
                AutopilotShipLevel::Release => {
                    "git push is blocked for child sessions or when release scope is closed."
                        .to_owned()
                }
            });
        }
        // In release scope: only push to the configured remote, and only HEAD:<default_branch> or a v* tag.
        let positionals: Vec<&str> = rest
            .iter()
            .filter(|a| !a.starts_with('-'))
            .map(String::as_str)
            .collect();
        if positionals.is_empty() {
            return Some(format!(
                "release push must explicitly name remote `{}` and refspec `HEAD:{}` or a `v*` tag.",
                self.remote, self.default_branch
            ));
        }
        if positionals[0] != self.remote {
            return Some(format!(
                "release push may only target configured remote `{}`, not `{}`.",
                self.remote, positionals[0]
            ));
        }
        if positionals.len() < 2 {
            return Some(format!(
                "release push must specify `HEAD:{}` or a `v*` tag.",
                self.default_branch
            ));
        }
        let expected_branch_ref = format!("HEAD:{}", self.default_branch);
        let expected_full_ref = format!("HEAD:refs/heads/{}", self.default_branch);
        for spec in &positionals[1..] {
            let allowed = *spec == expected_branch_ref
                || *spec == expected_full_ref
                || spec.starts_with('v')
                || spec.starts_with("refs/tags/v");
            if !allowed {
                return Some(format!(
                    "release push refspec `{spec}` is not allowed (only `{expected_branch_ref}` or `v*` tags)."
                ));
            }
        }
        None
    }

    fn check_gh(&self, args: &[String]) -> Option<String> {
        let sub = args.first().map(String::as_str).unwrap_or("");
        let action = args.get(1).map(String::as_str).unwrap_or("");
        match (sub, action) {
            ("release", "create" | "delete" | "edit" | "upload") => Some(
                "gh release mutations are forbidden; CI creates releases from pushed tags."
                    .to_owned(),
            ),
            ("pr", "create" | "merge" | "close" | "edit") => {
                Some("gh pr mutations are managed by Momo's runtime, not the agent.".to_owned())
            }
            ("workflow", "run") if !self.allows_release_commands() => {
                Some("gh workflow run is only allowed during a due release cycle.".to_owned())
            }
            _ => None,
        }
    }
}

fn collect_paths(input: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let Some(obj) = input.as_object() else {
        return found;
    };
    for key in PATH_KEYS {
        if let Some(path) = obj.get(*key).and_then(Value::as_str)
            && !path.is_empty()
        {
            found.push(path.to_owned());
        }
    }
    for key in ["paths", "files"] {
        if let Some(items) = obj.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(path) = item.as_str()
                    && !path.is_empty()
                {
                    found.push(path.to_owned());
                }
            }
        }
    }
    found
}

fn normalize_path(target: &str, base: &str) -> PathBuf {
    let raw = Path::new(target);
    let combined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        Path::new(base).join(raw)
    };
    let mut out = PathBuf::new();
    for comp in combined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_inside_root(target: &str, root: &str) -> bool {
    let norm_root = normalize_path(root, "/");
    let norm_target = normalize_path(target, root);
    norm_target == norm_root || norm_target.starts_with(&norm_root)
}

fn has_git_segment(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(seg) if seg == ".git"))
}

fn check_write_path(target: &str, root: &str) -> Option<String> {
    if target.contains("://") {
        return None;
    }
    let resolved = normalize_path(target, root);
    if has_git_segment(&resolved) {
        return Some(format!("editing under .git (`{target}`) is forbidden."));
    }
    if !is_inside_root(target, root) {
        return Some(format!(
            "path `{target}` resolves outside the worktree `{root}`."
        ));
    }
    None
}

fn split_shell_segments(input: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            current.push(ch);
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            current.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            current.push(ch);
            continue;
        }
        if !in_single && !in_double {
            if matches!(ch, ';' | '\n') {
                segments.push(std::mem::take(&mut current));
                continue;
            }
            if matches!(ch, '&' | '|') {
                if chars.peek() == Some(&ch) {
                    chars.next();
                }
                segments.push(std::mem::take(&mut current));
                continue;
            }
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn tokenize_shell(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for ch in segment.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && ch.is_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn guard(level: AutopilotShipLevel, release_open: bool) -> AutopilotToolGuard {
        AutopilotToolGuard {
            root: "/tmp/wt".to_owned(),
            role: "parent".to_owned(),
            ship_level: level,
            release_open,
            remote: "origin".to_owned(),
            default_branch: "main".to_owned(),
        }
    }

    #[test]
    fn blocks_git_push_on_local_and_push_levels_and_allows_scoped_release_push() {
        let local = guard(AutopilotShipLevel::Local, false);
        assert!(
            local
                .tool_refusal("run_command", &json!({"command": "git push origin HEAD"}))
                .is_some()
        );
        let push = guard(AutopilotShipLevel::Push, false);
        assert!(
            push.tool_refusal(
                "bash",
                &json!({"command": "git push origin autopilot/2026-12-07"})
            )
            .is_some()
        );
        let release = guard(AutopilotShipLevel::Release, true);
        assert!(
            release
                .tool_refusal(
                    "run_command",
                    &json!({"command": "git push origin HEAD:main"})
                )
                .is_none()
        );
        assert!(
            release
                .tool_refusal("run_command", &json!({"command": "git push origin v1.2.3"}))
                .is_none()
        );
        assert!(
            release
                .tool_refusal(
                    "run_command",
                    &json!({"command": "git push --force origin HEAD:main"})
                )
                .is_some()
        );
        assert!(
            release
                .tool_refusal(
                    "run_command",
                    &json!({"command": "git push upstream HEAD:main"})
                )
                .is_some()
        );
    }

    #[test]
    fn blocks_destructive_git_and_outside_worktree_writes() {
        let g = guard(AutopilotShipLevel::Push, false);
        assert!(
            g.tool_refusal(
                "run_command",
                &json!({"command": "git reset --hard HEAD~1"})
            )
            .is_some()
        );
        assert!(
            g.tool_refusal(
                "run_command",
                &json!({"command": "git commit --amend --no-edit"})
            )
            .is_some()
        );
        assert!(
            g.tool_refusal(
                "run_command",
                &json!({"command": "git status && cargo test"})
            )
            .is_none()
        );
        assert!(
            g.tool_refusal("write_file", &json!({"path": "/tmp/wt/src/lib.rs"}))
                .is_none()
        );
        assert!(
            g.tool_refusal("write_file", &json!({"path": "/tmp/other/secret.rs"}))
                .is_some()
        );
        assert!(
            g.tool_refusal("write_file", &json!({"path": "/tmp/wt/.git/config"}))
                .is_some()
        );
    }
}
