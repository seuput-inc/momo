//! Evidence from accepted native tool executions in one lane generation.
//! A check in progress when a file changes cannot verify that change.
mod check;
#[cfg(test)]
mod tests;

use crate::agent::{BackendId, ProviderCliKind as Cli};
use crate::agentctl::service::{
    text,
    types::CommandDetails,
    work::skills::{Completion, distill},
};
use check::{Check, Diagnostic};
use momo_checks::check::SessionCheck;
use momo_services::home_repo::{
    Error, LearningOutcome, PipelineEvent,
    curator::{Kind, Proposal},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::Arc,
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
    receipt: Option<Arc<SessionCheck>>,
}

struct Failure {
    epoch: usize,
    diagnosis: Option<Diagnostic>,
    receipt: Option<Arc<SessionCheck>>,
}

#[derive(Default)]
pub(crate) struct Tracker {
    origin: Option<super::HomeTurn>,
    scope: Option<String>,
    summary: Option<Proposal>,
    blocked: Option<PipelineEvent>,
    check_attempted: bool,
    unsafe_edit: bool,
    running: HashMap<String, Started>,
    epoch: usize,
    file: Option<String>,
    failures: HashMap<String, Failure>,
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
    pub(crate) fn for_turn(turn: &super::HomeTurn) -> Self {
        Self {
            scope: turn.shell_scope(),
            origin: Some(turn.clone()),
            ..Self::default()
        }
    }

    fn count(&self, event: PipelineEvent) {
        if let Some(origin) = &self.origin {
            origin.count(event);
        }
    }

    pub(crate) fn promoted(&mut self, origin: &super::HomeTurn) {
        let named = origin.shell_scope();
        if let (Some(pending), Some(scope)) = (&self.scope, &named) {
            SessionCheck::promote(pending, scope);
        }
        self.scope = named;
    }

    fn start_check(&self, action: &Action, cwd: &Path) -> Option<Arc<SessionCheck>> {
        let Action::Run(run, _) = action else {
            return None;
        };
        let tag = self.origin.as_ref()?.caller.process_tag.as_deref()?;
        let receipt = SessionCheck::start(
            tag,
            self.scope.as_deref()?,
            cwd.into(),
            run.cwd.clone(),
            run.key.clone(),
            run.command.clone(),
            self.file.clone(),
        );
        // Test tools can finish and rewrite an input within one filesystem clock tick.
        // Snapshot before the next synthetic frame, even if the mtime won't advance.
        #[cfg(test)]
        receipt.capture();
        #[cfg(not(test))]
        {
            let capture = receipt.clone();
            tokio::task::spawn_blocking(move || {
                capture.capture();
            });
        }
        Some(receipt)
    }

    pub(crate) fn observe(&mut self, backend: BackendId, frame: &Value, cwd: &Path) {
        let (Some(id), Some(name)) = (frame["toolCallId"].as_str(), frame["toolName"].as_str())
        else {
            return;
        };
        if id.is_empty() || id.len() > 256 {
            return;
        }
        if frame["type"] == "tool_execution_start" {
            self.summary = None;
            self.blocked = None;
            if let Some(action) = action(backend, name, &frame["args"], cwd, self.epoch) {
                self.check_attempted |= matches!(action, Action::Run(..));
                let receipt = self.start_check(&action, cwd);
                self.running.insert(
                    id.to_owned(),
                    Started {
                        name: name.into(),
                        action,
                        receipt,
                    },
                );
            } else if text::shell_tool(Some(backend), name) && !text::external_tool(&frame["args"])
            {
                self.check_attempted |= text::shell_command(&frame["args"])
                    .is_some_and(|command| text::is_check_command(&command));
                self.count(PipelineEvent::UnsupportedCommand);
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
        let Some(Started {
            action, receipt, ..
        }) = self.running.remove(id)
        else {
            return;
        };
        let layers = [&frame["result"]["details"], &frame["result"], frame];
        let mut details = CommandDetails::read(layers[0]);
        for layer in &layers[1..] {
            let flags = CommandDetails::read(layer);
            details.pending |= flags.pending;
            details.failed |= flags.failed;
        }
        match action {
            Action::Edit(target) if !error && !details.pending && !details.failed => {
                if let Some(scope) = &self.scope {
                    SessionCheck::invalidate(scope);
                }
                self.epoch += 1;
                self.file = match target {
                    EditTarget::Requested(file) => file,
                    EditTarget::StockResult => stock_edit_file(&frame["result"]["details"], cwd),
                };
                self.unsafe_edit |= self.file.is_none();
                self.passed.clear();
            }
            Action::Edit(_) => self.unsafe_edit = true,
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
                    .filter(|parts| parts[0]["type"] == "text")
                    .and_then(|parts| parts[0]["text"].as_str())
                    .filter(|text| text.len() <= 256 * 1024);
                let explicit_zero = layers.iter().any(|layer| {
                    ["exitCode", "exit_code", "ExitCode"]
                        .iter()
                        .any(|key| layer[key].as_i64() == Some(0))
                });
                let text = momo_base::vt::strip_vt_control_characters(output.unwrap_or_default())
                    .to_ascii_lowercase();
                let Some(success) = text::shell_result(&details, &text) else {
                    self.passed.remove(&run.key);
                    return;
                };
                let passed =
                    !error && success && output.is_some() && run.passed(&text, explicit_zero);
                if let Some(receipt) = &receipt {
                    receipt.finish(Some(passed));
                }
                if !passed {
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
                    self.failures.insert(
                        run.key,
                        Failure {
                            epoch,
                            diagnosis: issue,
                            receipt,
                        },
                    );
                } else {
                    self.count(PipelineEvent::CheckVerified);
                    self.outcomes.push(true);
                    let issue = self.failures.remove(&run.key);
                    if self.file.is_some()
                        && issue.as_ref().is_none_or(|failure| {
                            failure.epoch < epoch && failure.diagnosis.is_some()
                        })
                    {
                        if let Some(current) = &receipt
                            && let Some(old) = issue.as_ref().and_then(|f| f.receipt.as_ref())
                        {
                            current.after_edit(old);
                        }
                        let id = receipt.as_ref().map_or(id, |r| r.id());
                        let pass = self.passed.entry(run.key).or_insert((
                            run.name,
                            issue.and_then(|failure| failure.diagnosis),
                            String::new(),
                        ));
                        pass.2 = id.to_owned();
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn outcomes(&self) -> &[bool] {
        &self.outcomes
    }

    pub(crate) fn observation(&self) -> Option<&Proposal> {
        self.summary.as_ref().filter(|p| p.observation())
    }

    pub(crate) fn rejected(&self, error: &Error) {
        if let Some(origin) = &self.origin {
            origin.outcome(match error {
                Error::Forbidden | Error::AuthRequired => LearningOutcome::AccessDenied,
                Error::NoVerifiedCheck | Error::FailedCheck | Error::EvidenceExpired => {
                    LearningOutcome::NoEvidence
                }
                // Admission already counted this redacted refusal in the
                // inbox. Recording the tool result would count it twice.
                Error::SecretDetected
                | Error::TooLarge
                | Error::InvalidPath
                | Error::Firewall(_) => return,
                _ => LearningOutcome::Failed,
            });
        }
    }

    fn skipped(&self, missing: bool) {
        if let Some(origin) = &self.origin {
            origin.outcome(if missing {
                LearningOutcome::NoEvidence
            } else {
                LearningOutcome::NotSubmitted
            });
        }
    }

    pub(crate) fn completed(&self) {
        self.count(PipelineEvent::CompletedTurn);
        self.count(PipelineEvent::TrackerPreserved);
        if self.observation().is_some() {
            return;
        }
        if !self.outcomes.contains(&true) {
            self.count(PipelineEvent::NoVerifiedCheck);
        }
        if self.outcomes.is_empty() {
            if let Some(reason) = self.blocked {
                self.count(reason);
            }
            self.skipped(self.check_attempted);
        }
    }

    /// Never retain assistant prose. Only the last, successfully completed
    /// step can contribute a bounded structured case to the native tracker.
    pub(crate) fn complete_text(&mut self, text: &str, correction: bool) {
        self.summary = None;
        self.blocked = None;
        if text.trim().is_empty() {
            return;
        }
        if self.passed.is_empty() {
            // A failed, unfinished, unsupported or superseded check never
            // turns into an unverified success merely because the turn ended.
            if !correction && !self.check_attempted && !self.unsafe_edit && self.running.is_empty()
            {
                match Completion::observation(text) {
                    Ok(proposal) => self.summary = Some(proposal),
                    Err(reason) => self.blocked = Some(reason),
                }
            }
            return;
        }
        let completion = match Completion::parse(text) {
            Ok(completion) => completion,
            Err(reason) => {
                self.blocked = Some(reason);
                return;
            }
        };
        let recovered = self.passed.values().any(|(_, issue, _)| issue.is_some());
        self.summary = distill(completion, correction, recovered).map(|(p, _)| p);
    }

    pub(crate) async fn candidates(&self, correction: bool) -> Vec<(String, Proposal)> {
        if self.outcomes.is_empty() {
            return Vec::new();
        }
        if let Some(reason) = self.blocked {
            self.count(reason);
            self.skipped(false);
            return Vec::new();
        }
        if self.passed.is_empty() || !self.running.is_empty() || !self.failures.is_empty() {
            if self.outcomes.contains(&true) {
                self.count(PipelineEvent::NoReusableCandidate);
            }
            self.skipped(
                self.file.is_some() || !self.failures.is_empty() || !self.running.is_empty(),
            );
            return Vec::new();
        }
        let (Some(file), Some(scope)) = (&self.file, &self.scope) else {
            self.count(PipelineEvent::NoReusableCandidate);
            self.skipped(false);
            return Vec::new();
        };
        let mut cases = self.proposals(correction);
        if let Some(mut report) = self.summary.clone() {
            // A report describes the completed work once, even when several
            // different suites passed. Prefer a diagnosed rerun as its proof.
            let Some((name, issue, id)) = self
                .passed
                .values()
                .max_by_key(|(_, issue, _)| issue.is_some())
            else {
                return cases;
            };
            report.applies_to.push(format!("file:{file}"));
            if let Some(diagnosis) = issue {
                report.evidence.push(format!(
                    "Native {name} passed after resolving {}.",
                    diagnosis.name
                ));
            }
            cases = vec![(id.clone(), report)];
        } else if cases.is_empty() {
            // A filename plus a passing command alone would create the
            // same generic advice for every source file in the repository.
            self.count(PipelineEvent::NoReusableCandidate);
            self.skipped(false);
            return Vec::new();
        }
        let mut verified = Vec::new();
        for (run, case) in cases {
            let scope = scope.clone();
            let Ok(Some(id)) =
                tokio::task::spawn_blocking(move || SessionCheck::verified_id(&scope, &run)).await
            else {
                self.count(PipelineEvent::EvidenceExpired);
                continue;
            };
            verified.push((id, case));
        }
        if verified.is_empty() {
            self.skipped(true);
        }
        verified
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
