//! Workspace-rooted [`ToolExecutor`] implementing core built-in tools for Direct LLM API turns:
//! - `read_file` — bounded line-range and byte-capped file reader
//! - `write_file` — atomic temp-file-and-persist writer inside the workspace
//! - edit_file and apply_patch — unique UTF-8 replacements and unified diffs
//! - grep and glob — bounded workspace search respecting .gitignore
//! - `list_dir` — deterministic, bounded directory listing
//! - `run_command` — bounded stdout/stderr shell execution with timeout and `kill_on_drop`
//!
//! Every file and working-directory path is lexically normalized and canonicalized against the
//! workspace root to block `..` traversal and symlink escapes unless explicitly permitted by
//! [`LocalToolPolicy::allow_outside_workspace`].

mod documents;
mod history;
mod matching;
mod syntax;

use history::{History, Reads};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read as _};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::agent::adapter::BoxFuture;
use crate::agent::backends::direct_api::{
    ToolExecutionResult, ToolExecutor, ToolInvocation, ToolSchema,
};
use crate::agent::types::{AgentError, ApprovalMode};

pub const DEFAULT_MAX_READ_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_WRITE_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_MAX_LIST_ENTRIES: usize = 500;
pub const DEFAULT_MAX_COMMAND_OUTPUT_BYTES: usize = 128 * 1024;
pub const DEFAULT_COMMAND_TIMEOUT_SECS: u64 = 300;
const MAX_COMMAND_TIMEOUT_SECS: u64 = 600;
const PREVIEW_THRESHOLD: usize = 16 * 1024;
// Leave space for the reread hint below Direct API's 2048-byte pressure pruning.
const PREVIEW_BYTES: usize = 1792;

/// Resource limits and confinement policy for [`LocalToolExecutor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalToolPolicy {
    /// Whether even a FullAccess invocation may resolve paths outside its working directory.
    pub allow_outside_workspace: bool,
    pub max_read_bytes: usize,
    pub max_write_bytes: usize,
    pub max_list_entries: usize,
    pub max_command_output_bytes: usize,
    /// Maximum duration allowed for a single command.
    pub command_timeout: Duration,
    pub allow_run_command: bool,
}

impl Default for LocalToolPolicy {
    fn default() -> Self {
        Self {
            allow_outside_workspace: true,
            max_read_bytes: DEFAULT_MAX_READ_BYTES,
            max_write_bytes: DEFAULT_MAX_WRITE_BYTES,
            max_list_entries: DEFAULT_MAX_LIST_ENTRIES,
            max_command_output_bytes: DEFAULT_MAX_COMMAND_OUTPUT_BYTES,
            command_timeout: Duration::from_secs(MAX_COMMAND_TIMEOUT_SECS),
            allow_run_command: true,
        }
    }
}

/// Stock's Bun editor and search tools require omp. Direct API runs in Rust without it.
fn schema(name: &str, description: &str, properties: Value, required: &[&str]) -> ToolSchema {
    let mut input_schema = json!({
        "type": "object", "properties": properties, "additionalProperties": false
    });
    if !required.is_empty() {
        input_schema["required"] = json!(required);
    }
    ToolSchema {
        name: name.into(),
        description: description.into(),
        input_schema,
    }
}

pub fn builtin_tool_schemas(include_run_command: bool) -> Vec<ToolSchema> {
    let positive = json!({"type":"integer","minimum":1});
    let path = json!({"type":"string","description":"Absolute or workspace-relative"});
    let search = json!({
        "pattern":{"type":"string","minLength":1},
        "path":{"type":"string","description":"Workspace-relative file or dir (default .)"},
        "max_results":positive,
    });
    let mut grep = search.clone();
    grep["start_match"] = positive.clone();
    grep["literal"] = json!({"type":"boolean"});
    grep["glob"] = json!({"type":"string","description":"File filter, e.g. **/*.rs"});
    let mut schemas = vec![
        schema(
            "grep",
            "UTF-8 Rust regex or literal, honors .gitignore. path:line:text, 1-based start_match.",
            grep,
            &["pattern"],
        ),
        schema(
            "glob",
            "List glob matches (e.g. src/**/*.rs) honoring .gitignore.",
            search,
            &["pattern"],
        ),
        schema(
            "edit_file",
            "Read first. Unique text, or replace_all for exact matches.",
            json!({
                "path":{"type":"string"},"old_string":{"type":"string","minLength":1},
                "new_string":{"type":"string"},"replace_all":{"type":"boolean"}
            }),
            &["path", "old_string", "new_string"],
        ),
        schema(
            "apply_patch",
            "Read first. One unified diff (---/+++, unique @@ hunks).",
            json!({"path":{"type":"string"},"patch":{"type":"string"}}),
            &["path", "patch"],
        ),
        schema(
            "read_file",
            "UTF-8/PDF/Office/SQLite. 1-based lines. Set end_line to skip large previews.",
            json!({"path":path,"start_line":positive,"end_line":positive,"max_bytes":positive}),
            &["path"],
        ),
        schema(
            "write_file",
            "Atomic UTF-8. Read before overwriting. create_dirs defaults true.",
            json!({"path":path,"content":{"type":"string"},"create_dirs":{"type":"boolean"}}),
            &["path", "content"],
        ),
        schema(
            "list_dir",
            "List sorted entries (path defaults to .). Directories end in /.",
            json!({"path":path,"max_entries":positive}),
            &[],
        ),
    ];
    if include_run_command {
        schemas.push(schema(
            "run_command",
            "Run a shell command with timeout and bounded stdout/stderr. cwd defaults to workspace.",
            json!({
                "command":{"type":"string"},"cwd":{"type":"string"},
                "timeout_ms":{"type":"integer","minimum":1,"maximum":MAX_COMMAND_TIMEOUT_SECS * 1000,"default":DEFAULT_COMMAND_TIMEOUT_SECS * 1000}
            }),
            &["command"],
        ));
    }
    schemas
}

/// Resolves `requested` relative to `workspace_root`, canonicalizing the deepest existing ancestor
/// to prevent both `..` traversal and symlink escapes outside `workspace_root`.
pub fn resolve_confined_path(
    workspace_root: &Path,
    requested: &Path,
    allow_outside: bool,
) -> Result<PathBuf, AgentError> {
    let canonical_root =
        fs::canonicalize(workspace_root).map_err(|error| AgentError::InvalidSpec {
            message: format!(
                "workspace root `{}` is not accessible: {error}",
                workspace_root.display()
            ),
        })?;

    let raw = if requested.is_absolute() {
        requested.to_path_buf()
    } else {
        canonical_root.join(requested)
    };
    let normalized = lexically_normalize(&raw);

    let resolved = if normalized.exists() {
        fs::canonicalize(&normalized)?
    } else {
        canonicalize_with_missing_tail(&normalized)?
    };

    if !allow_outside && !resolved.starts_with(&canonical_root) {
        return Err(AgentError::InvalidSpec {
            message: format!(
                "path `{}` escapes workspace root `{}`",
                requested.display(),
                canonical_root.display()
            ),
        });
    }

    Ok(resolved)
}

fn lexically_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = matches!(out.components().next_back(), Some(Component::Normal(_)));
                if can_pop {
                    out.pop();
                }
            }
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn canonicalize_with_missing_tail(normalized: &Path) -> Result<PathBuf, AgentError> {
    let mut ancestor = normalized.to_path_buf();
    let mut tail = Vec::new();
    while !ancestor.exists() {
        let Some(name) = ancestor.file_name().map(std::ffi::OsStr::to_os_string) else {
            return Err(AgentError::InvalidSpec {
                message: format!("path `{}` has no existing ancestor", normalized.display()),
            });
        };
        tail.push(name);
        if !ancestor.pop() {
            return Err(AgentError::InvalidSpec {
                message: format!("path `{}` has no existing ancestor", normalized.display()),
            });
        }
    }
    let mut resolved = fs::canonicalize(&ancestor)?;
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    Ok(resolved)
}

/// Workspace-rooted [`ToolExecutor`] for Direct LLM API sessions.
#[derive(Debug, Clone, Default)]
pub struct LocalToolExecutor {
    workspace_root: Option<PathBuf>,
    policy: LocalToolPolicy,
    history: History,
}

impl LocalToolExecutor {
    /// Creates an executor rooted at each `invocation.cwd`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Pins every tool invocation to an explicit workspace root directory.
    pub fn with_root(workspace_root: impl Into<PathBuf>) -> Self {
        Self {
            workspace_root: Some(workspace_root.into()),
            ..Self::default()
        }
    }

    pub fn with_policy(mut self, policy: LocalToolPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn policy(&self) -> &LocalToolPolicy {
        &self.policy
    }

    fn effective_root<'a>(&'a self, invocation: &'a ToolInvocation) -> &'a Path {
        self.workspace_root
            .as_deref()
            .unwrap_or(invocation.cwd.as_path())
    }
}

impl ToolExecutor for LocalToolExecutor {
    fn list_tools(&self) -> Vec<ToolSchema> {
        builtin_tool_schemas(self.policy.allow_run_command)
    }

    fn execute(
        &self,
        invocation: ToolInvocation,
    ) -> BoxFuture<'_, Result<ToolExecutionResult, AgentError>> {
        let root = self.effective_root(&invocation).to_path_buf();
        let policy = LocalToolPolicy {
            allow_outside_workspace: self.policy.allow_outside_workspace
                && invocation.approval_mode == ApprovalMode::FullAccess,
            ..self.policy.clone()
        };
        let reads = Reads {
            history: self.history.clone(),
            scope: crate::sha256_hex(
                format!(
                    "{:?}|{:?}|{:?}",
                    root,
                    invocation.control_env.get(crate::procs::SESSION_TAG_ENV),
                    invocation.control_env.get(crate::agent::lease::ENV)
                )
                .as_bytes(),
            ),
        };
        Box::pin(async move {
            match invocation.name.as_str() {
                "read_file" | "list_dir" => {
                    // Keep blocking line and directory reads off the async worker.
                    tokio::task::spawn_blocking(move || {
                        if invocation.name == "read_file" {
                            exec_read_file(&root, &invocation.arguments, &policy, &reads)
                        } else {
                            exec_list_dir(&root, &invocation.arguments, &policy)
                        }
                    })
                    .await
                    .map_err(|e| AgentError::Transport {
                        message: e.to_string(),
                    })
                }
                "grep" | "glob" => {
                    let (cancel, rx) = tokio::sync::oneshot::channel::<()>();
                    let result = tokio::task::spawn_blocking(move || {
                        exec_search(&root, &invocation.arguments, &policy, &invocation.name, rx)
                            .unwrap_or_else(tool_err)
                    })
                    .await;
                    drop(cancel);
                    result.map_err(|e| AgentError::Transport {
                        message: e.to_string(),
                    })
                }
                "write_file" => Ok(exec_write_file(
                    &root,
                    &invocation.arguments,
                    &policy,
                    &reads,
                )),
                "edit_file" | "apply_patch" => Ok(exec_edit(
                    &root,
                    &invocation.arguments,
                    &policy,
                    invocation.name == "apply_patch",
                    &reads,
                )
                .unwrap_or_else(tool_err)),
                "run_command" => Ok(exec_run_command(
                    &root,
                    &invocation.arguments,
                    &policy,
                    &invocation.control_env,
                )
                .await),
                other => Ok(tool_err(format!("unknown built-in tool `{other}`"))),
            }
        })
    }
}

fn tool_ok(output: String) -> ToolExecutionResult {
    ToolExecutionResult {
        output,
        is_error: false,
    }
}

fn tool_err(message: String) -> ToolExecutionResult {
    ToolExecutionResult {
        output: message,
        is_error: true,
    }
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_str)
}

fn arg_usize(args: &Value, key: &str) -> Option<usize> {
    args.as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_u64)
}

fn arg_bool(args: &Value, key: &str) -> Option<bool> {
    args.as_object()
        .and_then(|map| map.get(key))
        .and_then(Value::as_bool)
}

fn exec_read_file(
    root: &Path,
    args: &Value,
    policy: &LocalToolPolicy,
    reads: &Reads,
) -> ToolExecutionResult {
    let Some(req_path) = arg_str(args, "path").filter(|p| !p.is_empty()) else {
        return tool_err("read_file requires non-empty `path`".to_owned());
    };
    let resolved =
        match resolve_confined_path(root, Path::new(req_path), policy.allow_outside_workspace) {
            Ok(path) => path,
            Err(error) => return tool_err(error.to_string()),
        };
    if !resolved.is_file() {
        return tool_err(format!("Expected a regular file at {req_path}"));
    }
    let file = match File::open(&resolved) {
        Ok(file) => file,
        Err(error) => return tool_err(format!("failed to open `{req_path}`: {error}")),
    };

    match documents::read(&file, &resolved) {
        Ok(Some(text)) => {
            return read_lines_inner(
                text.as_bytes(),
                req_path,
                args,
                policy.max_read_bytes,
                Some(text.len() as u64),
                || {},
            );
        }
        Err(err) => return tool_err(err),
        Ok(None) => {}
    }
    let len = file.metadata().map_or(0, |m| m.len());
    if len > policy.max_write_bytes as u64 {
        return read_lines_inner(
            &file,
            req_path,
            args,
            policy.max_read_bytes,
            Some(len),
            || {},
        );
    }
    // Read and fingerprint the same bounded snapshot, even for a line range.
    let mut bytes = Vec::new();
    if let Err(e) = file
        .take((policy.max_write_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
    {
        return tool_err(format!("failed reading `{req_path}`: {e}"));
    }
    if bytes.len() > policy.max_write_bytes {
        return tool_err("File grew during read; retry read_file".into());
    }
    read_lines_inner(
        bytes.as_slice(),
        req_path,
        args,
        policy.max_read_bytes,
        Some(len),
        || {
            if std::str::from_utf8(&bytes).is_ok() {
                reads.remember(&resolved, &bytes);
            }
        },
    )
}

// The caller either opened a confined workspace file or owns an anonymous
// session file. Keep range, byte cap and UTF-8 semantics identical for both.
pub(in crate::agent) fn read_lines(
    file: &File,
    req_path: &str,
    args: &Value,
    limit: usize,
) -> ToolExecutionResult {
    // Archive reads already have their own preview and range policy.
    read_lines_inner(file, req_path, args, limit, None, || {})
}

fn read_lines_inner(
    file: impl std::io::Read,
    req_path: &str,
    args: &Value,
    limit: usize,
    preview: Option<u64>,
    on_content: impl FnOnce(),
) -> ToolExecutionResult {
    let start_line = arg_usize(args, "start_line").unwrap_or(1).max(1);
    let end_line = arg_usize(args, "end_line");
    if let Some(end) = end_line
        && end < start_line
    {
        return tool_err(format!(
            "end_line ({end}) must be >= start_line ({start_line})"
        ));
    }
    let max_bytes = arg_usize(args, "max_bytes")
        .unwrap_or(limit)
        .min(limit)
        .max(1);

    let mut reader = BufReader::new(file);
    let mut out = String::new();
    let mut line_buf = String::new();
    let mut line_no = 0usize;
    let mut bytes = 0u64;
    let mut truncated = false;

    loop {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) => break,
            Ok(n) => bytes += n as u64,
            Err(error) => return tool_err(format!("failed reading `{req_path}`: {error}")),
        }
        line_no += 1;
        if line_no < start_line {
            continue;
        }
        if let Some(end) = end_line
            && line_no > end
        {
            break;
        }
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            truncated = true;
            break;
        }
        if line_buf.len() <= remaining {
            out.push_str(&line_buf);
        } else {
            let cut = line_buf.floor_char_boundary(remaining);
            out.push_str(&line_buf[..cut]);
            truncated = true;
            break;
        }
    }

    // A truncation notice alone does not establish a read.
    if !out.is_empty() || (bytes == 0 && start_line == 1) {
        on_content();
    }
    if let Some(file_size) = preview
        && end_line.is_none()
        && out.len() > PREVIEW_THRESHOLD
    {
        // Do not scan beyond the old read limit just to count the rest of a large file.
        let size = if truncated {
            file_size.max(bytes)
        } else {
            bytes
        };
        let qualifier = if truncated { "at least " } else { "" };
        out.truncate(out.floor_char_boundary(PREVIEW_BYTES));
        let next = start_line + out.bytes().filter(|&b| b == b'\n').count();
        if let Some(last) = out.rfind('\n') {
            out.truncate(last + 1);
        }
        out.push_str(&format!(
            "\n[Preview. File has {qualifier}{line_no} lines, {size} bytes. Continue with read_file on the same path, start_line={next} and end_line={next} or higher.]"
        ));
    }
    if truncated {
        out.push_str(&format!("\n[truncated at {max_bytes} bytes]"));
    }
    tool_ok(out)
}

fn exec_write_file(
    root: &Path,
    args: &Value,
    policy: &LocalToolPolicy,
    reads: &Reads,
) -> ToolExecutionResult {
    let Some(req_path) = arg_str(args, "path").filter(|p| !p.is_empty()) else {
        return tool_err("write_file requires non-empty `path`".to_owned());
    };
    let Some(content) = arg_str(args, "content") else {
        return tool_err("write_file requires string `content`".to_owned());
    };
    let resolved =
        match resolve_confined_path(root, Path::new(req_path), policy.allow_outside_workspace) {
            Ok(p) => p,
            Err(e) => return tool_err(e.to_string()),
        };
    let expected = match fs::symlink_metadata(&resolved) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Ok(meta) if meta.is_file() => match reads.original(&resolved, policy.max_write_bytes) {
            Ok(text) => Some(text),
            Err(e) => return tool_err(e),
        },
        _ => return tool_err("Expected a regular file or a new path".into()),
    };
    save_text(
        root,
        req_path,
        content,
        policy,
        arg_bool(args, "create_dirs").unwrap_or(true),
        Save {
            path: &resolved,
            expected: expected.as_deref(),
            reads,
        },
    )
}

struct Save<'a> {
    path: &'a Path,
    expected: Option<&'a str>,
    reads: &'a Reads,
}

fn save_text(
    root: &Path,
    req_path: &str,
    content: &str,
    policy: &LocalToolPolicy,
    create_dirs: bool,
    save: Save<'_>,
) -> ToolExecutionResult {
    let resolved = save.path;
    if content.len() > policy.max_write_bytes {
        return tool_err(format!(
            "content size ({} bytes) exceeds limit ({} bytes)",
            content.len(),
            policy.max_write_bytes
        ));
    }

    let Some(parent) = resolved.parent() else {
        return tool_err(format!("path `{req_path}` has no parent directory"));
    };

    if !parent.exists() {
        if !create_dirs {
            return tool_err(format!(
                "parent directory for `{req_path}` does not exist and create_dirs is false"
            ));
        }
        if let Err(error) = fs::create_dir_all(parent) {
            return tool_err(format!("failed creating parent directories: {error}"));
        }
    }

    // Re-check canonicalized parent after directory creation to rule out symlink races.
    if !policy.allow_outside_workspace {
        let Ok(canonical_root) = fs::canonicalize(root) else {
            return tool_err("workspace root is not accessible".to_owned());
        };
        match fs::canonicalize(parent) {
            Ok(canonical_parent) if canonical_parent.starts_with(&canonical_root) => {}
            _ => {
                return tool_err(format!(
                    "resolved parent for `{req_path}` escapes workspace root"
                ));
            }
        }
    }

    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(resolved).map_or(0o600, |m| m.permissions().mode() & 0o777)
    };
    #[cfg(not(unix))]
    let mode = 0o600;
    let unchanged = || {
        if !resolve_confined_path(root, Path::new(req_path), policy.allow_outside_workspace)
            .is_ok_and(|p| p == resolved)
        {
            return false;
        }
        match save.expected {
            None => fs::symlink_metadata(resolved)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
            Some(old) => {
                let mut bytes = Vec::new();
                File::open(resolved)
                    .and_then(|f| f.take(old.len() as u64 + 1).read_to_end(&mut bytes))
                    .is_ok()
                    && bytes == old.as_bytes()
            }
        }
    };
    match crate::disk::tree::write_atomic_if(
        resolved,
        content.as_bytes(),
        Some(mode),
        0o755,
        &unchanged,
    ) {
        Ok(true) => {
            if save.expected.is_some() {
                save.reads.remember(resolved, content.as_bytes());
            }
            let mut result = format!("wrote {} bytes to {req_path}", content.len());
            if let Some(warning) = syntax::diagnostic(resolved, content) {
                result.push_str(&warning);
            }
            tool_ok(result)
        }
        Ok(false) => tool_err("File changed during edit; read it again".into()),
        Err(error) => tool_err(format!("Failed saving {req_path}: {}", error.message)),
    }
}

// Apply only to the explicitly approved path. No file creation,
// renames or secondary targets. Validate every hunk before staging a write.
fn apply_diff(original: &str, diff: &str, path: &str) -> Result<String, String> {
    fn range(value: &str, sign: char) -> Option<(usize, usize)> {
        let value = value.strip_prefix(sign)?;
        let (line, count) = value.split_once(',').unwrap_or((value, "1"));
        let line: usize = line.parse().ok()?;
        let count = count.parse().ok()?;
        Some((
            if count == 0 {
                line
            } else {
                line.checked_sub(1)?
            },
            count,
        ))
    }
    let invalid = "Invalid unified diff or mismatched target";
    let mut lines = diff.lines().peekable();
    if lines.peek().is_some_and(|l| l.starts_with("diff --git ")) {
        lines.next();
        if lines.peek().is_some_and(|l| l.starts_with("index ")) {
            lines.next();
        }
    }
    for (prefix, side) in [("--- ", "a/"), ("+++ ", "b/")] {
        let header = lines
            .next()
            .and_then(|l| l.strip_prefix(prefix))
            .ok_or(invalid)?;
        let target = header.split('\t').next().ok_or(invalid)?;
        if target != path && target.strip_prefix(side) != Some(path) {
            return Err(invalid.into());
        }
    }
    let mut matcher = matching::Matcher::new(original);
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out = String::new();
    let (mut src, mut dst, mut cursor) = (0usize, 0usize, 0usize);
    let mut shifted = false;
    if lines.peek().is_none() {
        return Err(invalid.into());
    }
    while let Some(header) = lines.next() {
        let mut fields = header.split_whitespace();
        if fields.next() != Some("@@") {
            return Err(invalid.into());
        }
        let (start, removed) = fields.next().and_then(|s| range(s, '-')).ok_or(invalid)?;
        let (target, added) = fields.next().and_then(|s| range(s, '+')).ok_or(invalid)?;
        if fields.next() != Some("@@")
            || start < src
            || dst.checked_add(start - src) != Some(target)
        {
            return Err(invalid.into());
        }
        src = start.checked_add(removed).ok_or(invalid)?;
        dst = target.checked_add(added).ok_or(invalid)?;
        let mut hunk = Vec::new();
        let mut old = Vec::new();
        let mut written = 0;
        while old.len() < removed || written < added {
            let line = lines.next().ok_or(invalid)?;
            let tag = *line.as_bytes().first().ok_or(invalid)?;
            if !matches!(tag, b' ' | b'-' | b'+') {
                return Err(invalid.into());
            }
            let no_newline = lines.next_if_eq(&r"\ No newline at end of file").is_some();
            let mut text = line[1..].to_owned();
            if !no_newline {
                text.push_str(newline);
            }
            if tag != b'+' {
                old.push(hunk.len());
            }
            if tag != b'-' {
                written += 1;
            }
            hunk.push((tag, text));
        }
        if old.len() != removed || written != added {
            return Err(invalid.into());
        }
        let pos = if removed == 0 {
            // No anchor: a pure insertion can only use an unshifted, valid offset.
            if shifted || start > matcher.lines.len() {
                return Err(invalid.into());
            }
            start
        } else {
            let context = old.iter().map(|&i| hunk[i].1.as_str()).collect::<Vec<_>>();
            matcher.unique(&context, true)?.start
        };
        if pos < cursor {
            return Err(invalid.into());
        }
        shifted |= pos != start;
        out.extend(matcher.lines[cursor..pos].iter().copied());
        cursor = pos;
        for (tag, line) in hunk {
            match tag {
                b'+' => out.push_str(&line),
                b' ' => out.push_str(matcher.lines[cursor]),
                _ => {}
            }
            if tag != b'+' {
                cursor += 1;
            }
        }
    }
    out.extend(matcher.lines[cursor..].iter().copied());
    Ok(out)
}

// Drop of the requesting turn closes the channel, including when a steer
// interrupts an in-progress directory walk on the blocking pool.
fn exec_search(
    root: &Path,
    args: &Value,
    policy: &LocalToolPolicy,
    name: &str,
    mut cancel: tokio::sync::oneshot::Receiver<()>,
) -> Result<ToolExecutionResult, String> {
    let pattern = arg_str(args, "pattern")
        .filter(|s| !s.is_empty())
        .ok_or("Missing search pattern")?;
    let path = arg_str(args, "path").unwrap_or(".");
    let target = resolve_confined_path(root, Path::new(path), policy.allow_outside_workspace)
        .map_err(|e| e.to_string())?;
    if !target.exists() {
        return Err(format!("No such path: {path}"));
    }
    let base = if target.is_file() {
        target.parent().ok_or("Invalid path")?
    } else {
        &target
    };
    let glob = name == "glob";
    let filter = if glob {
        Some(pattern)
    } else {
        arg_str(args, "glob")
    };
    let matcher = filter
        .map(|p| {
            globset::GlobBuilder::new(p)
                .literal_separator(true)
                .build()
                .map(|g| g.compile_matcher())
                .map_err(|e| e.to_string())
        })
        .transpose()?;
    let regex = if glob {
        None
    } else {
        let expr = if arg_bool(args, "literal") == Some(true) {
            regex::escape(pattern)
        } else {
            pattern.to_owned()
        };
        Some(regex::Regex::new(&expr).map_err(|e| e.to_string())?)
    };
    let limit = arg_usize(args, "max_results")
        .unwrap_or(policy.max_list_entries)
        .max(1)
        .min(policy.max_list_entries);
    let mut out = String::new();
    let mut count = 0;
    let mut preview = (0, 0);
    let mut append = |line: &str| {
        if count >= limit || out.len() + line.len() + 1 > policy.max_read_bytes {
            return false;
        }
        count += 1;
        out.push_str(line);
        out.push('\n');
        if out.len() <= PREVIEW_BYTES {
            preview = (count, out.len());
        }
        true
    };
    let start_match = arg_usize(args, "start_match");
    let start = start_match.unwrap_or(1).max(1);
    let mut skip = start - 1;
    let mut files = 0;
    let mut truncated = false;
    let walk = ignore::WalkBuilder::new(&target)
        .require_git(false)
        .follow_links(false)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .sort_by_file_name(Ord::cmp)
        .build();
    'files: for entry in walk {
        if cancel.try_recv() != Err(tokio::sync::oneshot::error::TryRecvError::Empty) {
            break;
        }
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        let relative = entry.path().strip_prefix(base).map_err(|e| e.to_string())?;
        if matcher.as_ref().is_some_and(|m| !m.is_match(relative)) {
            continue;
        }
        let display = relative.to_string_lossy().replace('\\', "/");
        let Some(regex) = &regex else {
            if !append(&display) {
                truncated = true;
                break;
            }
            continue;
        };
        let mut file = BufReader::new(File::open(entry.path()).map_err(|e| e.to_string())?);
        let mut line = Vec::new();
        let mut matched = false;
        for number in 1usize.. {
            if cancel.try_recv() != Err(tokio::sync::oneshot::error::TryRecvError::Empty) {
                break 'files;
            }
            line.clear();
            let n = (&mut file)
                .take(1024 * 1024)
                .read_until(b'\n', &mut line)
                .map_err(|e| e.to_string())?;
            if n == 0 || line.contains(&0) || (n == 1024 * 1024 && !line.ends_with(b"\n")) {
                break;
            }
            let Ok(text) = std::str::from_utf8(&line) else {
                break;
            };
            let text = text.trim_end_matches(['\r', '\n']);
            if !regex.is_match(text) {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if !append(&format!("{display}:{number}:{text}")) {
                truncated = true;
                break 'files;
            }
            if !matched {
                files += 1;
                matched = true;
            }
        }
    }
    // Page the same sorted walk, without storing potentially private search output.
    // A single explicitly requested hit can exceed the preview budget.
    let exact = start_match.is_some() && limit == 1;
    if !glob && !exact && out.len() > PREVIEW_THRESHOLD {
        let (shown, end) = preview;
        out.truncate(if shown == 0 {
            out.floor_char_boundary(PREVIEW_BYTES)
        } else {
            end
        });
        let next = start + shown;
        out.push_str(&format!(
            "\n[Preview. Collected {count} matches in {files} files. Narrow with path/glob or repeat grep with start_match={next}. Add max_results=1 for one full hit.]"
        ));
    }
    if truncated {
        out.push_str("[truncated]");
    }
    Ok(tool_ok(out))
}

fn exec_edit(
    root: &Path,
    args: &Value,
    policy: &LocalToolPolicy,
    patch: bool,
    reads: &Reads,
) -> Result<ToolExecutionResult, String> {
    let required = |key: &str| arg_str(args, key).ok_or_else(|| format!("Missing string {key}"));
    let path = required("path")?;
    let file = resolve_confined_path(root, Path::new(path), policy.allow_outside_workspace)
        .map_err(|e| e.to_string())?;
    if !file.is_file() {
        return Err("Expected an existing file".into());
    }
    let original = reads.original(&file, policy.max_write_bytes)?;
    let updated = if patch {
        let diff = required("patch")?;
        if diff.len() > policy.max_write_bytes {
            return Err("Patch exceeds edit limit".into());
        }
        apply_diff(&original, diff, path)?
    } else {
        let old = required("old_string")?;
        let new = required("new_string")?;
        matching::replace(
            &original,
            old,
            new,
            arg_bool(args, "replace_all").unwrap_or(false),
            policy.max_write_bytes,
        )?
    };
    if updated == original {
        return Err("Edit would not change the file".into());
    }
    Ok(save_text(
        root,
        path,
        &updated,
        policy,
        false,
        Save {
            path: &file,
            expected: Some(&original),
            reads,
        },
    ))
}

fn exec_list_dir(root: &Path, args: &Value, policy: &LocalToolPolicy) -> ToolExecutionResult {
    let req_path = arg_str(args, "path")
        .filter(|p| !p.is_empty())
        .unwrap_or(".");
    let resolved =
        match resolve_confined_path(root, Path::new(req_path), policy.allow_outside_workspace) {
            Ok(path) => path,
            Err(error) => return tool_err(error.to_string()),
        };
    let read_dir = match fs::read_dir(&resolved) {
        Ok(iter) => iter,
        Err(error) => return tool_err(format!("failed listing `{req_path}`: {error}")),
    };

    let limit = arg_usize(args, "max_entries")
        .unwrap_or(policy.max_list_entries)
        .min(policy.max_list_entries)
        .max(1);

    let mut entries = Vec::new();
    for item in read_dir {
        let Ok(entry) = item else {
            continue;
        };
        let mut label = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            label.push('/');
        }
        entries.push(label);
    }
    entries.sort();

    let total = entries.len();
    let truncated = total > limit;
    entries.truncate(limit);
    let mut output = entries.join("\n");
    if truncated {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(&format!("[truncated: showing {limit} of {total} entries]"));
    }
    tool_ok(output)
}

fn command_timeout(args: &Value, policy: &LocalToolPolicy) -> Duration {
    arg_u64(args, "timeout_ms")
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(DEFAULT_COMMAND_TIMEOUT_SECS))
        .min(
            policy
                .command_timeout
                .min(Duration::from_secs(MAX_COMMAND_TIMEOUT_SECS)),
        )
        .max(Duration::from_millis(1))
}

// Catch literal root deletions before launching a shell. Provider-owned shells run outside this executor.
fn root_delete_refusal(command: &str) -> Option<&'static str> {
    #[derive(serde::Deserialize)]
    struct Policy {
        command: Vec<String>,
        operand: String,
        root: Vec<String>,
        refusal: String,
    }
    struct Guard {
        command: regex::Regex,
        operand: regex::Regex,
        root: regex::Regex,
        refusal: String,
    }
    static DELETE: std::sync::OnceLock<Guard> = std::sync::OnceLock::new();
    let guard = DELETE.get_or_init(|| {
        let policy: Policy = serde_json::from_str(include_str!(
            "../../../../../../../resources/gui-bridge/shell-delete-policy.json"
        ))
        .expect("shell delete policy");
        let compile = |re: &str| {
            regex::RegexBuilder::new(re)
                .case_insensitive(true)
                .build()
                .expect("shell delete pattern")
        };
        Guard {
            command: compile(&policy.command.concat()),
            operand: compile(&policy.operand),
            root: compile(&policy.root.concat()),
            refusal: policy.refusal,
        }
    });
    for command in guard.command.captures_iter(command) {
        for operand in guard.operand.captures_iter(&command[1]) {
            let Some(raw) = operand.iter().skip(1).flatten().next() else {
                continue;
            };
            let path = raw.as_str().replace("\\ ", " ").replace('\\', "/");
            if guard.root.is_match(&crate::fs::path::join(false, &[&path])) {
                return Some(&guard.refusal);
            }
        }
    }
    None
}

/// The managed child owns a hidden console. Start the shell that writes to our pipes *after*
/// chcp so even cmd builtins like echo start with UTF-8 instead of the machine's OEM code page.
#[cfg(windows)]
fn windows_shell_command(command: &str) -> Command {
    use std::os::windows::process::CommandExt as _;

    let mut cmd = Command::new(std::env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into()));
    // Delayed expansion inserts the command after the outer shell has parsed its own operators.
    // Only the inner shell interprets the caller's quotes, %, !, pipes and redirections. It
    // inherits the private console and job, clears the handoff variable and returns the exit code.
    cmd.env("MOMO_RUN_COMMAND", windows_shell_line(command));
    cmd.as_std_mut().raw_arg(concat!(
        r#"/d /v:on /s /c ""%SystemRoot%\System32\chcp.com" 65001 >nul 2>&1 & "#,
        r#""%SystemRoot%\System32\cmd.exe" /d /v:off /s /c "set MOMO_RUN_COMMAND=& !MOMO_RUN_COMMAND!"""#,
    ));
    cmd
}

#[cfg(any(windows, test))]
fn windows_shell_line(command: &str) -> String {
    // Match only a direct PowerShell invocation. In particular, never parse switches in script
    // arguments (-File), after another command, or override an explicit -OutputFormat.
    static POWERSHELL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)^[ \t]*(?:"(?:[^"\r\n]*[\\/])?(?:powershell|pwsh)(?:\.exe)?"|"#,
            r#"(?:[^"\s&|<>^]*[\\/])?(?:powershell|pwsh)(?:\.exe)?)"#,
            r"(?:[ \t]+-(?:noprofile|nop|nologo|noninteractive|noni|sta|mta|(?:executionpolicy|ep|windowstyle)[ \t]+\w+))*",
            r"[ \t]+(-(?:command|c|encodedcommand|enc|e))[ \t]+",
        ))
        .expect("PowerShell command prefix")
    });
    if let Some(args) = POWERSHELL.captures(command) {
        let flag = args.get(1).unwrap();
        let script = &command[args.get(0).unwrap().end()..];
        // Text also prevents Windows PowerShell serializing redirected progress as CLIXML for
        // -EncodedCommand. Leave the caller's encoded payload and stdin mode (-) intact.
        let mut line = command[..flag.start()].to_owned();
        line.push_str("-OutputFormat Text ");
        line.push_str(flag.as_str());
        line.push(' ');
        if flag.as_str()[..2].eq_ignore_ascii_case("-c") && script.trim() != "-" {
            // -Command joins the remaining arguments. Supply a separate, quoted statement so
            // cmd.exe sees the caller's original quotes, pipes and redirections unchanged.
            line.push_str(r#""$OutputEncoding=[System.Text.UTF8Encoding]::new($false); [Console]::InputEncoding=$OutputEncoding; [Console]::OutputEncoding=$OutputEncoding;" "#);
        }
        line.push_str(script);
        line
    } else {
        command.to_owned()
    }
}

async fn exec_run_command(
    root: &Path,
    args: &Value,
    policy: &LocalToolPolicy,
    control_env: &std::collections::BTreeMap<String, String>,
) -> ToolExecutionResult {
    if !policy.allow_run_command {
        return tool_err("run_command is disabled by LocalToolPolicy".to_owned());
    }
    let Some(command) = arg_str(args, "command").filter(|c| !c.trim().is_empty()) else {
        return tool_err("run_command requires non-empty `command`".to_owned());
    };
    if let Some(reason) = root_delete_refusal(command) {
        return tool_err(reason.to_owned());
    }
    let req_cwd = arg_str(args, "cwd")
        .filter(|p| !p.is_empty())
        .unwrap_or(".");
    let effective_cwd =
        match resolve_confined_path(root, Path::new(req_cwd), policy.allow_outside_workspace) {
            Ok(path) => path,
            Err(error) => return tool_err(error.to_string()),
        };
    let timeout = command_timeout(args, policy);

    #[cfg(windows)]
    let mut cmd = windows_shell_command(command);
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };

    crate::agent::backends::detect::clear_control_locators(&mut cmd);
    let mut env = control_env.clone();
    crate::agent::backends::detect::with_workspace_tool_env(&effective_cwd, &mut env).await;
    cmd.envs(env);
    cmd.current_dir(&effective_cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // A turn held to reading (`permission_scope::scoped_arguments`): git writes no lock and runs no helper.
    if args
        .get(crate::agent::permission_scope::READ_ONLY_ENV_ARG)
        .and_then(Value::as_bool)
        == Some(true)
    {
        for name in crate::agent::permission_scope::READ_ONLY_ENV_REMOVED {
            cmd.env_remove(name);
        }
        cmd.envs(
            crate::agent::permission_scope::read_only_shell_env()
                .iter()
                .copied(),
        );
    }

    #[cfg(unix)]
    crate::sys::own_group(cmd.as_std_mut());
    let (mut child, mut tree) =
        match crate::agent::backends::detect::spawn_managed_child(&mut cmd, "run_command") {
            Ok(started) => started,
            Err(error) => return tool_err(format!("failed to spawn command: {error}")),
        };

    let Some(stdout) = child.stdout.take() else {
        tree.terminate_and_wait(&mut child).await;
        return tool_err("command stdout pipe unavailable".to_owned());
    };
    let Some(stderr) = child.stderr.take() else {
        tree.terminate_and_wait(&mut child).await;
        return tool_err("command stderr pipe unavailable".to_owned());
    };

    let cap = policy.max_command_output_bytes;
    let wait_all = async {
        let (out_res, err_res, status_res) = tokio::join!(
            read_bounded(stdout, cap),
            read_bounded(stderr, cap),
            child.wait()
        );
        (out_res, err_res, status_res)
    };

    let (out_res, err_res, status_res) = match tokio::time::timeout(timeout, wait_all).await {
        Ok(done) => done,
        Err(_) => {
            tree.terminate_and_wait(&mut child).await;
            return tool_err(format!(
                "command timed out after {} ms",
                timeout.as_millis()
            ));
        }
    };

    let status = match status_res {
        Ok(status) => {
            tree.mark_reaped();
            status
        }
        Err(error) => return tool_err(format!("failed waiting for command: {error}")),
    };
    let (stdout_bytes, stdout_trunc) = out_res.unwrap_or_default();
    let (stderr_bytes, stderr_trunc) = err_res.unwrap_or_default();

    let mut report = format!("exit_code: {}\n", status.code().unwrap_or(-1));
    let stdout_text = String::from_utf8_lossy(&stdout_bytes);
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    if !stdout_text.is_empty() {
        report.push_str("stdout:\n");
        report.push_str(&stdout_text);
        if !stdout_text.ends_with('\n') {
            report.push('\n');
        }
        if stdout_trunc {
            report.push_str(&format!("[stdout truncated at {cap} bytes]\n"));
        }
    }
    if !stderr_text.is_empty() {
        report.push_str("stderr:\n");
        report.push_str(&stderr_text);
        if !stderr_text.ends_with('\n') {
            report.push('\n');
        }
        if stderr_trunc {
            report.push_str(&format!("[stderr truncated at {cap} bytes]\n"));
        }
    }

    ToolExecutionResult {
        output: report,
        is_error: !status.success(),
    }
}

async fn read_bounded<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> std::io::Result<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    let mut truncated = false;
    let mut buf = [0u8; 4096];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        let remaining = limit.saturating_sub(out.len());
        if remaining > 0 {
            let take = n.min(remaining);
            out.extend_from_slice(&buf[..take]);
            if take < n {
                truncated = true;
            }
        } else {
            truncated = true;
        }
    }
    Ok((out, truncated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::backends::direct_api::build_http_request;
    use crate::agent::{DirectApiProvider, SessionSpec};

    #[test]
    fn compact_descriptions_preserve_builtin_constraints() {
        let tools = builtin_tool_schemas(true);
        assert_eq!(builtin_tool_schemas(false), tools[..7]);
        let contracts = [
            (
                "grep",
                "pattern",
                "path max_results literal glob start_match",
            ),
            ("glob", "pattern", "path max_results"),
            ("edit_file", "path old_string new_string", "replace_all"),
            ("apply_patch", "path patch", ""),
            ("read_file", "path", "start_line end_line max_bytes"),
            ("write_file", "path content", "create_dirs"),
            ("list_dir", "", "path max_entries"),
            ("run_command", "command", "cwd timeout_ms"),
        ];
        assert_eq!(tools.len(), contracts.len());
        for (tool, (name, required, optional)) in tools.iter().zip(contracts) {
            assert_eq!(tool.name, name);
            let schema = &tool.input_schema;
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            let keys = required.split_whitespace().collect::<Vec<_>>();
            assert_eq!(
                schema.get("required"),
                (!keys.is_empty()).then(|| json!(keys)).as_ref()
            );
            let props = schema["properties"].as_object().unwrap();
            assert_eq!(
                props.len(),
                keys.len() + optional.split_whitespace().count()
            );
            for key in keys.into_iter().chain(optional.split_whitespace()) {
                let mut property = props[key].clone();
                property.as_object_mut().unwrap().remove("description");
                let expected = match key {
                    "literal" | "replace_all" | "create_dirs" => json!({"type":"boolean"}),
                    "pattern" | "old_string" => json!({"type":"string","minLength":1}),
                    "timeout_ms" => {
                        json!({"type":"integer","minimum":1,"maximum":600000,"default":300000})
                    }
                    "start_line" | "end_line" | "max_bytes" | "max_entries" | "max_results"
                    | "start_match" => {
                        json!({"type":"integer","minimum":1})
                    }
                    _ => json!({"type":"string"}),
                };
                assert_eq!(property, expected, "{name}.{key}");
            }
        }
    }

    #[test]
    fn builtin_schema_wire_budget() {
        let tools = builtin_tool_schemas(true);
        let spec = SessionSpec::new("schema", ".");
        for provider in [
            DirectApiProvider::Anthropic,
            DirectApiProvider::OpenAi,
            DirectApiProvider::OpenAiCompatible,
            DirectApiProvider::OpenRouter,
            DirectApiProvider::Google,
        ] {
            let request =
                build_http_request(provider, &spec, &[], &tools, Some("test"), None).unwrap();
            let wire = &request.body["tools"];
            assert_eq!(wire.as_array().unwrap().len(), tools.len());
            // f2a5e2edc, full local catalog. Compare each provider's actual envelope.
            let before = match provider {
                DirectApiProvider::Anthropic => 3545,
                DirectApiProvider::OpenAi => 3673,
                _ => 3777,
            };
            let bytes = wire.to_string().len();
            eprintln!("{provider:?} {bytes}/{before} bytes");
            assert!(bytes * 100 <= before * 85, "{provider:?}: {bytes} bytes");
        }
    }

    pub(super) fn invoke(cwd: &Path, name: &str, arguments: Value) -> ToolInvocation {
        ToolInvocation {
            approval_mode: ApprovalMode::Ask,
            control_env: Default::default(),
            call_id: "call-1".to_owned(),
            name: name.to_owned(),
            arguments,
            cwd: cwd.to_path_buf(),
        }
    }

    #[tokio::test]
    async fn exact_edits_and_unified_diffs_validate_before_writing() {
        let ws = tempfile::tempdir().unwrap();
        let file = ws.path().join("text");
        fs::write(&file, "abc\nabc\nx\n").unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        assert!(
            !executor
                .execute(invoke(ws.path(), "read_file", json!({"path":"text"})))
                .await
                .unwrap()
                .is_error
        );
        let edit = |args| executor.execute(invoke(ws.path(), "edit_file", args));
        for old in ["", "b", "missing"] {
            assert!(
                edit(json!({"path":"text","old_string":old,"new_string":"z"}))
                    .await
                    .unwrap()
                    .is_error
            );
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "abc\nabc\nx\n");
        assert!(
            !edit(json!({"path":"text","old_string":"abc","new_string":"한글","replace_all":true}))
                .await
                .unwrap()
                .is_error
        );
        let patch = |diff: &str| {
            executor.execute(invoke(
                ws.path(),
                "apply_patch",
                json!({"path":"text","patch":diff}),
            ))
        };
        let diff = "--- a/text\n+++ b/text\n@@ -1,2 +1,2 @@\n-한글\n+one\n 한글\n@@ -3 +3,2 @@\n-x\n+y\n+z\n";
        for bad in [
            diff.replace("b/text", "b/elsewhere"),
            diff.replace("-x", "-unknown"),
            diff.replace("+3,2", "+3,3"),
        ] {
            assert!(patch(&bad).await.unwrap().is_error);
            assert_eq!(fs::read_to_string(&file).unwrap(), "한글\n한글\nx\n");
        }
        assert!(!patch(diff).await.unwrap().is_error);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\n한글\ny\nz\n");
        assert_eq!(
            apply_diff(
                "a\r\nb",
                "--- t\n+++ t\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n",
                "t"
            )
            .unwrap(),
            "a\r\nc\r\n"
        );
    }

    #[tokio::test]
    async fn large_workspace_lookups_keep_ranges_byte_caps_and_utf8() {
        let ws = tempfile::tempdir().unwrap();
        let path = ws.path().join("data");
        let executor = LocalToolExecutor::with_root(ws.path());
        let read = |args| executor.execute(invoke(ws.path(), "read_file", args));
        let small = "한글\r\n".repeat(2048);
        assert_eq!(small.len(), 16 * 1024);
        fs::write(&path, &small).unwrap();
        assert_eq!(read(json!({"path":"data"})).await.unwrap().output, small);

        let long = "한".repeat(10000);
        fs::write(&path, format!("first\n{long}")).unwrap();
        let preview = read(json!({"path":"data","start_line":2})).await.unwrap();
        assert!(preview.output.len() < 16 * 1024);
        assert!(preview.output.starts_with("한") && !preview.output.contains('�'));
        assert!(preview.output.contains("2 lines") && preview.output.contains("30006 bytes"));
        assert!(preview.output.contains("start_line=2"));
        let range = json!({"path":"data","start_line":2,"end_line":2});
        assert_eq!(read(range).await.unwrap().output, long);
        let capped = read(json!({"path":"data","start_line":2,"max_bytes":5}))
            .await
            .unwrap();
        assert_eq!(capped.output, "한\n[truncated at 5 bytes]");
        let bad = read(json!({"path":"data","start_line":2,"end_line":1}))
            .await
            .unwrap();
        assert!(bad.is_error);
        assert_eq!(bad.output, "end_line (1) must be >= start_line (2)");
        fs::write(&path, [small.as_bytes(), b"\n\xff"].concat()).unwrap();
        assert!(read(json!({"path":"data"})).await.unwrap().is_error);
    }

    #[tokio::test]
    async fn large_workspace_lookups_can_reread_a_single_long_match_without_archiving() {
        let ws = tempfile::tempdir().unwrap();
        let line = format!("{} Authorization: Basic dGVzdDp0ZXN0", "한".repeat(10000));
        fs::write(ws.path().join("data"), format!("{line}\n한\n")).unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        let grep = |args| executor.execute(invoke(ws.path(), "grep", args));
        let preview = grep(json!({"pattern":"한","max_results":1}))
            .await
            .unwrap()
            .output;
        assert!(preview.starts_with("data:1:한") && preview.len() < 16 * 1024);
        assert!(preview.contains("start_match=1") && preview.contains("[truncated]"));
        assert!(!preview.contains("momo-output://") && !preview.contains("Authorization"));
        let exact = grep(json!({"pattern":"한","start_match":1,"max_results":1}))
            .await
            .unwrap();
        assert_eq!(exact.output, format!("data:1:{line}\n[truncated]"));
    }

    #[tokio::test]
    async fn grep_declaration_hits_bound_a_read_without_a_symbol_tool() {
        let ws = tempfile::tempdir().unwrap();
        let path = "lib.rs";
        let body = "fn target() {\r\n    log(\"한글\");\r\n}\r\n";
        fs::write(
            ws.path().join(path),
            format!("// target()\r\n{body}fn next() {{}}\r\n"),
        )
        .unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        let run = |name: &str, args| executor.execute(invoke(ws.path(), name, args));
        let hits = run("grep", json!({"path":path,"pattern":"^fn "}))
            .await
            .unwrap();
        assert!(!hits.is_error);
        let mut lines = hits
            .output
            .lines()
            .map(|hit| hit.split(':').nth(1).unwrap().parse::<usize>().unwrap());
        let start = lines.next().unwrap();
        let end = lines.next().unwrap() - 1;
        let read = run(
            "read_file",
            json!({"path":path,"start_line":start,"end_line":end}),
        )
        .await
        .unwrap();
        assert!(!read.is_error);
        assert_eq!(read.output, body);
    }

    #[tokio::test]
    async fn repo_search_skips_replays_but_preserves_source_and_explicit_paths() {
        let ws = tempfile::tempdir().unwrap();
        fs::copy("../../../../.ignore", ws.path().join(".ignore")).unwrap();
        let replay = "native/momo/crates/agentctl/src/agentctl/service/captured.json";
        let catalog = "native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json";
        for path in [
            replay,
            "native/momo/crates/agentctl/src/agentctl/app/captured/list.json",
            "native/momo/crates/core/src/pool/run-captured.json",
            "e2e/fixtures/work-verdict-corpus.json",
            catalog,
            "src/captured.json",
        ] {
            let file = ws.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "needle\n").unwrap();
        }
        let executor = LocalToolExecutor::with_root(ws.path());
        let grep = |path| {
            executor.execute(invoke(
                ws.path(),
                "grep",
                json!({"pattern":"needle","path":path}),
            ))
        };
        let hits = grep(".").await.unwrap();
        assert_eq!(
            hits.output,
            format!("{catalog}:1:needle\nsrc/captured.json:1:needle\n")
        );
        assert_eq!(
            grep(replay).await.unwrap().output,
            "captured.json:1:needle\n"
        );
    }

    #[tokio::test]
    async fn searches_respect_ignores_limits_and_confinement() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(ws.path().join("src")).unwrap();
        for path in ["src/a.rs", "b.rs", "hidden.rs", "src/file.txt"] {
            fs::write(ws.path().join(path), "needle 12\nneedle 34\n").unwrap();
        }
        fs::write(ws.path().join(".gitignore"), "hidden.rs\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), ws.path().join("escape")).unwrap();
        fs::write(outside.path().join("outside.rs"), "needle 99\n").unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        let search = |name: &str, args| executor.execute(invoke(ws.path(), name, args));
        let files = search("glob", json!({"pattern":"**/*.rs"})).await.unwrap();
        assert_eq!(
            files.output.lines().collect::<Vec<_>>(),
            ["b.rs", "src/a.rs"]
        );
        let hits = search(
            "grep",
            json!({"pattern":r"needle \d+","glob":"**/*.rs","max_results":2}),
        )
        .await
        .unwrap();
        assert_eq!(hits.output.matches("needle").count(), 2);
        assert!(hits.output.contains("b.rs:1:"));
        assert!(!hits.output.contains("outside"));
        assert!(
            search("grep", json!({"pattern":"["}))
                .await
                .unwrap()
                .is_error
        );
        assert!(
            !search("grep", json!({"pattern":"[","literal":true}))
                .await
                .unwrap()
                .is_error
        );
        assert!(
            search("glob", json!({"pattern":"*","path":outside.path()}))
                .await
                .unwrap()
                .is_error
        );
    }
    #[test]
    fn command_timeouts_use_the_bash_default_and_cap_explicit_requests() {
        let policy = LocalToolPolicy::default();
        for (args, seconds) in [
            (json!({}), 300),
            (json!({"timeout_ms": 45000}), 45),
            (json!({"timeout_ms": 600000}), 600),
            (json!({"timeout_ms": 900000}), 600),
        ] {
            assert_eq!(
                command_timeout(&args, &policy),
                Duration::from_secs(seconds)
            );
        }
    }

    #[test]
    fn shell_deletes_protect_roots_and_allow_specific_uninstalls_and_cleanup() {
        let cases: Value =
            serde_json::from_str(include_str!("../shell_delete_cases.json")).unwrap();
        for (key, blocked) in [("blocked", true), ("allowed", false)] {
            for command in cases[key].as_array().unwrap() {
                assert_eq!(
                    root_delete_refusal(command.as_str().unwrap()).is_some(),
                    blocked,
                    "{command}"
                );
            }
        }
    }

    #[tokio::test]
    async fn only_full_access_runs_app_cleanup_with_an_external_working_directory() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let app = outside.path().join("orca");
        fs::create_dir(&app).unwrap();
        fs::write(app.join("cache"), "data").unwrap();
        fs::write(outside.path().join("other"), "keep").unwrap();
        let executor = LocalToolExecutor::default();
        #[cfg(windows)]
        let command = "powershell.exe -NoProfile -Command \"Remove-Item -LiteralPath 'orca' -Recurse -Force\"";
        #[cfg(not(windows))]
        let command = "rm -rf -- 'orca'";
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::AutoApprove,
            ApprovalMode::ReadOnly,
            ApprovalMode::FullAccess,
        ] {
            let mut call = invoke(
                ws.path(),
                "run_command",
                json!({"command":command, "cwd":outside.path()}),
            );
            call.approval_mode = mode;
            let result = executor.execute(call).await.unwrap();
            assert_eq!(
                result.is_error,
                mode != ApprovalMode::FullAccess,
                "{mode:?}: {}",
                result.output
            );
            assert_eq!(app.exists(), mode != ApprovalMode::FullAccess);
            assert!(outside.path().join("other").is_file());
        }
    }

    #[tokio::test]
    async fn external_file_access_is_specific_to_the_invocations_full_access_mode() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("note.txt");
        fs::write(&file, "original").unwrap();
        let executor = LocalToolExecutor::default();
        for mode in [
            ApprovalMode::Ask,
            ApprovalMode::ReadOnly,
            ApprovalMode::AutoApprove,
            ApprovalMode::FullAccess,
        ] {
            for (name, args) in [
                ("read_file", json!({"path": &file})),
                ("list_dir", json!({"path": outside.path()})),
                ("write_file", json!({"path": &file, "content":"updated"})),
            ] {
                let mut call = invoke(ws.path(), name, args);
                call.approval_mode = mode;
                let result = executor.execute(call).await.unwrap();
                assert_eq!(
                    result.is_error,
                    mode != ApprovalMode::FullAccess,
                    "{mode:?} {name}: {}",
                    result.output
                );
            }
            assert_eq!(
                fs::read_to_string(&file).unwrap(),
                if mode == ApprovalMode::FullAccess {
                    "updated"
                } else {
                    "original"
                }
            );
        }
    }

    #[test]
    fn rejects_parent_traversal_and_absolute_escapes_outside_workspace() {
        let ws = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.txt");
        fs::write(&secret, "top-secret").unwrap();

        let err = resolve_confined_path(ws.path(), Path::new("../outside.txt"), false).unwrap_err();
        assert_eq!(err.code(), "invalid_spec");

        let abs_err = resolve_confined_path(ws.path(), &secret, false).unwrap_err();
        assert_eq!(abs_err.code(), "invalid_spec");

        // Explicit opt-in permits reading outside paths.
        let allowed = resolve_confined_path(ws.path(), &secret, true).unwrap();
        assert_eq!(allowed, fs::canonicalize(&secret).unwrap());
    }

    #[tokio::test]
    async fn executes_write_read_list_and_bounds_outputs() {
        let ws = tempfile::tempdir().unwrap();
        let executor = LocalToolExecutor::with_root(ws.path()).with_policy(LocalToolPolicy {
            max_read_bytes: 20,
            max_list_entries: 2,
            ..LocalToolPolicy::default()
        });

        assert_eq!(executor.list_tools().len(), 8);

        let write_res = executor
            .execute(invoke(
                ws.path(),
                "write_file",
                json!({
                    "path": "nested/notes.txt",
                    "content": "line1\nline2\nline3\nline4\nline5\n",
                }),
            ))
            .await
            .unwrap();
        assert!(!write_res.is_error, "{}", write_res.output);

        let range_res = executor
            .execute(invoke(
                ws.path(),
                "read_file",
                json!({ "path": "nested/notes.txt", "start_line": 2, "end_line": 3 }),
            ))
            .await
            .unwrap();
        assert!(!range_res.is_error);
        assert_eq!(range_res.output, "line2\nline3\n");

        let capped_res = executor
            .execute(invoke(
                ws.path(),
                "read_file",
                json!({ "path": "nested/notes.txt" }),
            ))
            .await
            .unwrap();
        assert!(!capped_res.is_error);
        assert!(capped_res.output.contains("[truncated at 20 bytes]"));

        // Traversal attempt via tool returns structured is_error=true result.
        let blocked = executor
            .execute(invoke(
                ws.path(),
                "read_file",
                json!({ "path": "../../etc/hosts" }),
            ))
            .await
            .unwrap();
        assert!(blocked.is_error);
        assert!(blocked.output.contains("escapes workspace root"));

        fs::write(ws.path().join("a.txt"), "a").unwrap();
        fs::write(ws.path().join("b.txt"), "b").unwrap();
        fs::write(ws.path().join("c.txt"), "c").unwrap();
        let list_res = executor
            .execute(invoke(ws.path(), "list_dir", json!({})))
            .await
            .unwrap();
        assert!(!list_res.is_error);
        assert!(list_res.output.contains("a.txt"));
        assert!(
            list_res
                .output
                .contains("[truncated: showing 2 of 4 entries]")
        );
    }

    #[tokio::test]
    async fn a_command_of_a_turn_held_to_reading_runs_with_git_kept_from_locks_and_helpers() {
        let ws = tempfile::tempdir().unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        #[cfg(windows)]
        let command = "echo [%GIT_OPTIONAL_LOCKS%][%GIT_CONFIG_KEY_1%]";
        #[cfg(not(windows))]
        let command = "echo [$GIT_OPTIONAL_LOCKS][$GIT_CONFIG_KEY_1]";
        let input = json!({ "command": command });
        let scope = Some(crate::agent::types::TurnPermissionScope::MemoryUpkeep);
        // What a direct API's held turn executes, whatever the model sent.
        let held = crate::agent::permission_scope::scoped_arguments(scope, "run_command", &input);
        let res = executor
            .execute(invoke(ws.path(), "run_command", held))
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.output);
        assert!(res.output.contains("[0][diff.external]"), "{}", res.output);
        // An ordinary turn's command runs as it always did.
        let free = crate::agent::permission_scope::scoped_arguments(None, "run_command", &input);
        assert_eq!(free, input);
    }

    #[tokio::test]
    async fn project_discovery_env_reaches_the_direct_api_shell() {
        let ws = tempfile::tempdir().unwrap();
        let command = if cfg!(windows) {
            "echo %MOMO_CLI_COMMAND%[%USERPROFILE%]"
        } else {
            "echo \"$MOMO_CLI_COMMAND[$HOME]\""
        };
        let mut call = invoke(ws.path(), "run_command", json!({"command":command}));
        call.control_env
            .insert("MOMO_CLI_COMMAND".into(), "fixture momo".into());
        let result = LocalToolExecutor::default().execute(call).await.unwrap();
        let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
        assert!(
            !result.is_error && result.output.contains(&format!("fixture momo[{home}]")),
            "{}",
            result.output
        );
    }

    #[test]
    fn windows_shell_only_adjusts_direct_powershell_commands() {
        for command in [
            r#"echo "한글 & text">"quoted output.txt" && exit /b 17"#,
            r#"echo powershell -c "hello""#,
            r#"powershell -File "my script.ps1" -Command verb"#,
            r#"pwsh -OutputFormat XML -Command "Write-Output 3""#,
        ] {
            assert_eq!(windows_shell_line(command), command);
        }
        let script = r#""'한글' | findstr .; exit 17" 2>errors.txt"#;
        for prefix in [
            "powershell.exe -NoProfile -NonInteractive -Command",
            "PwSh -c",
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -ExecutionPolicy Bypass -C"#,
        ] {
            let line = windows_shell_line(&format!("{prefix} {script}"));
            assert!(line.contains("-OutputFormat Text "), "{line}");
            assert!(line.contains("$OutputEncoding=[System.Text.UTF8Encoding]::new($false);"));
            assert!(line.contains("[Console]::InputEncoding=$OutputEncoding;"));
            assert!(line.contains("[Console]::OutputEncoding=$OutputEncoding;"));
            assert!(line.ends_with(script));
        }
        let encoded = windows_shell_line("powershell -NoProfile -EncodedCommand MQArADEA");
        assert!(
            encoded.ends_with("powershell -NoProfile -OutputFormat Text -EncodedCommand MQArADEA")
        );
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_run_command_returns_utf8_without_setup_output_and_keeps_exit_code() {
        use base64::Engine as _;

        let ws = tempfile::tempdir().unwrap();
        // EncodedCommand takes UTF-16LE input. Its stdout still needs to be UTF-8
        // without injecting a statement into the caller's encoded script.
        let script: Vec<u8> = "'한글'; exit 17"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = format!(
            "powershell.exe -NoProfile -NonInteractive -EncodedCommand {}",
            base64::engine::general_purpose::STANDARD.encode(script)
        );
        for (command, expected) in [
            ("echo 한글&exit /b 17", "한글"),
            (r#"echo "한글 & !echo!"&exit /b 17"#, r#""한글 & !echo!""#),
            (
                r#"powershell.exe -NoProfile -NonInteractive -Command "'한글' | findstr.exe .; exit 17""#,
                "한글",
            ),
            (encoded.as_str(), "한글"),
        ] {
            let result = LocalToolExecutor::default()
                .execute(invoke(ws.path(), "run_command", json!({"command":command})))
                .await
                .unwrap();
            assert!(result.is_error, "{command}");
            assert_eq!(
                result.output.replace("\r\n", "\n"),
                format!("exit_code: 17\nstdout:\n{expected}\n"),
                "{command}",
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_run_command_preserves_quoted_arguments() {
        let ws = tempfile::tempdir().unwrap();
        let res = LocalToolExecutor::default()
            .execute(invoke(
                ws.path(),
                "run_command",
                json!({
                    "command": r#"echo "hello world">"quoted output.txt""#
                }),
            ))
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.output);
        assert_eq!(
            fs::read_to_string(ws.path().join("quoted output.txt"))
                .unwrap()
                .trim_end(),
            r#""hello world""#
        );
    }

    #[tokio::test]
    async fn executes_bounded_run_command_and_honors_disable_policy() {
        let ws = tempfile::tempdir().unwrap();
        let executor = LocalToolExecutor::with_root(ws.path());
        let res = executor
            .execute(invoke(
                ws.path(),
                "run_command",
                json!({ "command": "echo hello-momo" }),
            ))
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.output);
        assert!(res.output.contains("hello-momo"));

        let disabled = LocalToolExecutor::with_root(ws.path()).with_policy(LocalToolPolicy {
            allow_run_command: false,
            ..LocalToolPolicy::default()
        });
        assert_eq!(disabled.list_tools().len(), 7);
        let denied = disabled
            .execute(invoke(
                ws.path(),
                "run_command",
                json!({ "command": "echo hi" }),
            ))
            .await
            .unwrap();
        assert!(denied.is_error);
    }
}

#[cfg(test)]
mod regression;
