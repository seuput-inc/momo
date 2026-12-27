//! Evidence from accepted native tool executions in one lane generation.
//! A check in progress when a file changes cannot verify that change.
mod check;
#[cfg(test)]
mod tests;

use crate::agent::{BackendId, ProviderCliKind as Cli};
use check::{Check, Diagnostic};
use momo_services::home_repo::curator::{Kind, Proposal};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

enum Action {
    Edit(Option<String>),
    Run(Check, usize),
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

pub(super) fn source_file(path: &str, cwd: &Path) -> Option<String> {
    let path = Path::new(path);
    let path = if path.is_absolute() {
        path.strip_prefix(cwd).ok()?
    } else {
        path
    };
    let file = path.to_str()?.trim_start_matches("./").replace('\\', "/");
    if file.len() > 192
        || file.split('/').any(|part| {
            part.is_empty()
                || part.starts_with('.')
                || !part
                    .chars()
                    .all(|c| c.is_alphanumeric() || "_.-".contains(c))
        })
        || !matches!(
            file.rsplit_once('.')?.1,
            "rs" | "c"
                | "cpp"
                | "h"
                | "hpp"
                | "cs"
                | "go"
                | "java"
                | "swift"
                | "kt"
                | "py"
                | "rb"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "vue"
                | "svelte"
                | "css"
        )
    {
        return None;
    }
    Some(file)
}

fn action(
    backend: BackendId,
    name: &str,
    args: &Value,
    cwd: &Path,
    epoch: usize,
) -> Option<Action> {
    use BackendId::{DirectApi, ProviderCli};
    if ["server", "ServerName", "ToolName"]
        .iter()
        .any(|key| args.get(key).is_some())
    {
        return None;
    }
    let path = match (backend, name) {
        (DirectApi(_) | ProviderCli(Cli::Antigravity), "run_command")
        | (ProviderCli(Cli::ClaudeCode), "Bash")
        | (ProviderCli(Cli::Codex), "shell") => {
            return Some(Action::Run(check::parse(args, cwd)?, epoch));
        }
        (DirectApi(_), "apply_patch" | "edit_file" | "write_file") => &args["path"],
        (ProviderCli(Cli::ClaudeCode), "Edit" | "MultiEdit" | "Write") => &args["file_path"],
        (ProviderCli(Cli::Codex), "apply_patch") => &args["changes"][0]["path"],
        (
            ProviderCli(Cli::Antigravity),
            "replace_file_content" | "multi_replace_file_content" | "write_to_file",
        ) => &args["TargetFile"],
        _ => return None,
    };
    Some(Action::Edit(
        path.as_str().and_then(|path| source_file(path, cwd)),
    ))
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
        if frame["type"] != "tool_execution_end" {
            return;
        }
        let Some(Started {
            name: expected,
            action,
        }) = self.running.remove(id)
        else {
            return;
        };
        let Some(error) = frame["isError"].as_bool() else {
            return;
        };
        if name != expected {
            return;
        }
        match action {
            Action::Edit(file) if !error => {
                self.epoch += 1;
                self.file = file;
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
                let output = frame["result"]["content"][0]["text"]
                    .as_str()
                    .filter(|text| text.len() <= 256 * 1024)
                    .unwrap_or_default();
                let text = momo_base::vt::strip_vt_control_characters(output).to_ascii_lowercase();
                if error {
                    self.passed.remove(&run.key);
                    let issue = check::failure(&text);
                    if issue.is_some() {
                        self.outcomes.push(false);
                    }
                    self.failures.insert(run.key, (epoch, issue));
                } else if run.passed(&text) {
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
                } else {
                    self.passed.remove(&run.key);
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
