//! Evidence from accepted native tool executions in one lane generation.
//! A check in progress when a file changes cannot verify that change.
mod check;
#[cfg(test)]
mod tests;

use crate::agent::{BackendId, ProviderCliKind as Cli};
use crate::agentctl::service::{text, types::CommandDetails};
use check::{Check, Diagnostic};
use momo_services::home_repo::curator::{Kind, Proposal};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

enum Action {
    Edit(EditTarget),
    Run(Check, usize),
}

enum EditTarget {
    // A rejected path must never be replaced by a path in the result.
    Requested(Option<String>),
    StockResult,
}

struct Started {
    name: String,
    action: Action,
}

#[derive(Default)]
pub(crate) struct Tracker {
    running: HashMap<String, Started>,
    epoch: usize,
    file: Option<String>,
    failures: HashMap<String, (usize, Option<Diagnostic>)>,
    passed: BTreeMap<String, (&'static str, Option<Diagnostic>, String)>,
    outcomes: Vec<bool>,
}

fn sensitive_name(part: &str) -> bool {
    let part = part.to_ascii_lowercase().replace('-', "_");
    [
        "api_key",
        "apikey",
        "private_key",
        "id_rsa",
        "service_account",
    ]
    .iter()
    .any(|s| part.contains(s))
        || part.split(['.', '_']).any(|word| {
            [
                "env",
                "secret",
                "secrets",
                "password",
                "passwords",
                "passwd",
                "credential",
                "credentials",
                "token",
                "tokens",
            ]
            .contains(&word)
        })
}

pub(super) fn source_file(path: &str, cwd: &Path) -> Option<String> {
    const NAMES: &[&str] = &[
        "makefile",
        "dockerfile",
        "justfile",
        "go.mod",
        "cmakelists.txt",
        "requirements.txt",
        "readme.txt",
    ];
    const EXTENSIONS: &[&str] = &[
        "rs", "c", "cpp", "h", "hpp", "cs", "go", "java", "swift", "kt", "py", "rb", "js", "jsx",
        "ts", "tsx", "mjs", "vue", "svelte", "css", "scss", "less", "html", "sql", "sh", "ps1",
        "bat", "cmd", "cjs", "cts", "mts", "kts", "dart", "php", "scala", "toml", "json", "jsonc",
        "yaml", "yml", "ini", "xml", "md", "mdx", "rst", "adoc",
    ];
    let path = Path::new(path);
    let path = if path.is_absolute() {
        path.strip_prefix(cwd).ok()?
    } else {
        path
    };
    let normalized = path.to_str()?.replace('\\', "/");
    let file = normalized.trim_start_matches("./");
    if file.len() > 192
        || file.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || sensitive_name(part)
                || !part
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        })
        || momo_base::redact::secret_like(file) != file
    {
        return None;
    }
    let name = file.rsplit('/').next()?.to_ascii_lowercase();
    if !NAMES.contains(&name.as_str()) && !EXTENSIONS.contains(&name.rsplit_once('.')?.1) {
        return None;
    }
    Some(file.to_owned())
}

// Stock's edit input can be opaque. Only consider paths from its completed
// file operations, never from the patch text or a tool device's response.
fn stock_edit_file(details: &Value, cwd: &Path) -> Option<String> {
    if let Some(files) = details.get("perFileResults") {
        return files.as_array()?.iter().find_map(|file| {
            if !file["isError"].is_null() && file["isError"] != false {
                return None;
            }
            let path = source_file(file["path"].as_str()?, cwd)?;
            match file.get("move") {
                Some(target) => source_file(target.as_str()?, cwd),
                None => Some(path),
            }
        });
    }
    source_file(details["path"].as_str()?, cwd)
}

fn action(
    backend: BackendId,
    name: &str,
    args: &Value,
    cwd: &Path,
    epoch: usize,
) -> Option<Action> {
    use BackendId::{DirectApi, Omp, ProviderCli};
    if text::shell_tool(Some(backend), name) {
        return Some(Action::Run(check::parse(args, cwd)?, epoch));
    }
    if text::external_tool(args) {
        return None;
    }
    let path = match (backend, name) {
        (DirectApi(_), "apply_patch" | "edit_file" | "write_file") => &args["path"],
        (Omp, "edit" | "write") => {
            if args.is_object() && args.get("path").is_none() {
                return Some(Action::Edit(EditTarget::StockResult));
            }
            &args["path"]
        }
        (ProviderCli(Cli::ClaudeCode), "Edit" | "MultiEdit" | "Write") => &args["file_path"],
        (ProviderCli(Cli::Codex), "apply_patch") => {
            let changes = &args["changes"];
            let file = match changes {
                Value::Array(files) => files
                    .iter()
                    .filter_map(|f| f["path"].as_str())
                    .find_map(|p| source_file(p, cwd)),
                Value::Object(files) => files.keys().find_map(|p| source_file(p, cwd)),
                _ => None,
            };
            return Some(Action::Edit(EditTarget::Requested(file)));
        }
        (
            ProviderCli(Cli::Antigravity),
            "replace_file_content" | "multi_replace_file_content" | "write_to_file",
        ) => &args["TargetFile"],
        _ => return None,
    };
    Some(Action::Edit(EditTarget::Requested(
        path.as_str().and_then(|path| source_file(path, cwd)),
    )))
}

impl Tracker {
    pub(crate) fn observe(&mut self, backend: BackendId, frame: &Value, cwd: &Path) {
        let (Some(id), Some(name)) = (frame["toolCallId"].as_str(), frame["toolName"].as_str())
        else {
            return;
        };
        if id.is_empty() || id.len() > 256 {
            return;
        }
        if frame["type"] == "tool_execution_start" {
            if let Some(action) = action(backend, name, &frame["args"], cwd, self.epoch) {
                self.running.insert(
                    id.to_owned(),
                    Started {
                        name: name.into(),
                        action,
                    },
                );
            }
            return;
        }
        // A mismatched or malformed end must leave its invocation pending.
        if frame["type"] != "tool_execution_end"
            || self.running.get(id).is_none_or(|call| call.name != name)
        {
            return;
        }
        let Some(error) = frame["isError"].as_bool() else {
            return;
        };
        let Some(Started { action, .. }) = self.running.remove(id) else {
            return;
        };
        let details = CommandDetails::read(&frame["result"]["details"]);
        match action {
            Action::Edit(target) if !error && !details.pending && !details.failed => {
                self.epoch += 1;
                self.file = match target {
                    EditTarget::Requested(file) => file,
                    EditTarget::StockResult => stock_edit_file(&frame["result"]["details"], cwd),
                };
                self.passed.clear();
            }
            Action::Run(run, epoch)
                if epoch == self.epoch
                    && !self
                        .running
                        .values()
                        .any(|call| matches!(call.action, Action::Edit(_))) =>
            {
                // Missing or oversized output cannot establish success,
                // but a later failure still invalidates the previous pass.
                let output = frame["result"]["content"]
                    .as_array()
                    .filter(|parts| parts.len() == 1)
                    .and_then(|parts| parts[0]["text"].as_str())
                    .filter(|text| text.len() <= 256 * 1024)
                    .unwrap_or_default();
                let text = momo_base::vt::strip_vt_control_characters(output).to_ascii_lowercase();
                let Some(success) = text::shell_result(&details, &text) else {
                    self.passed.remove(&run.key);
                    return;
                };
                if error || !success || !run.passed(&text) {
                    self.passed.remove(&run.key);
                    // Output alone can veto a correction, but cannot prove a repair.
                    let issue = if error || details.failed {
                        check::failure(&text)
                    } else {
                        None
                    };
                    if issue.is_some() {
                        self.outcomes.push(false);
                    }
                    self.failures.insert(run.key, (epoch, issue));
                } else {
                    self.outcomes.push(true);
                    let issue = self.failures.remove(&run.key);
                    if self.file.is_some()
                        && issue.is_none_or(|(version, diagnosis)| {
                            version < epoch && diagnosis.is_some()
                        })
                    {
                        self.passed.entry(run.key).or_insert((
                            run.name,
                            issue.and_then(|(_, diagnostic)| diagnostic),
                            id.to_owned(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn outcomes(&self) -> &[bool] {
        &self.outcomes
    }

    pub(crate) fn proposals(&self, correction: bool) -> Vec<(String, Proposal)> {
        let Some(file) = &self.file else {
            return Vec::new();
        };
        if !self.running.is_empty() {
            return Vec::new();
        }
        self.passed
            .values()
            .filter_map(|(name, issue, id)| {
                let diagnosis = issue
                    .or((correction && self.failures.is_empty()).then_some(check::CORRECTION))?;
                let evidence = if issue.is_some() {
                    format!(
                        "Native {name} failed before the edit and passed on an identical rerun."
                    )
                } else {
                    format!(
                        "Owner correction followed by a code edit and a successful native {name}."
                    )
                };
                let mut title =
                    format!("{name} {} in {}", diagnosis.name, file.rsplit('/').next()?);
                // Keep the check and diagnostic even for long source names.
                title.truncate(title.floor_char_boundary(80));
                Some((
                    id.clone(),
                    Proposal {
                        kind: if correction {
                            Kind::Correction
                        } else {
                            Kind::Lesson
                        },
                        title,
                        problem: format!("{} before editing {file}.", diagnosis.name),
                        resolution: format!(
                            "{} Verify changes to {file} with {name}.",
                            diagnosis.advice
                        ),
                        applies_to: vec![format!("file:{file}")],
                        evidence: vec![evidence],
                        suggested_links: Vec::new(),
                    },
                ))
            })
            .collect()
    }
}
