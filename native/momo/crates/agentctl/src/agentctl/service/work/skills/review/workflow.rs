//! Normalize completed calls, never model tool requests or streaming deltas.
//! Only operation classes and outcomes can cross the helper boundary.
use crate::agentctl::service::text::shell_tool;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Workflow {
    trace: VecDeque<(&'static str, bool)>,
    calls: usize,
    failures: usize,
    edits: usize,
    checked: bool,
}

impl Workflow {
    pub(super) fn observe(&mut self, tool: &str, failed: bool) {
        let step = match tool {
            "grep" | "find" | "search" | "glob" | "Grep" | "Glob" | "grep_search"
            | "find_by_name" | "search_files" | "list_files" | "list_dir" => "search",
            "read" | "Read" | "read_file" | "view_file" | "view_file_outline" => "read",
            "edit"
            | "write"
            | "ast_edit"
            | "Edit"
            | "MultiEdit"
            | "Write"
            | "apply_patch"
            | "edit_file"
            | "write_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "write_to_file" => "edit",
            name if shell_tool(None, name) => "run",
            _ => "other",
        };
        if self.trace.len() == 32 {
            self.trace.pop_front();
        }
        if failed {
            self.failures += 1;
            self.checked = false;
        }
        self.trace.push_back((step, failed));
        if step == "other" || failed {
            return;
        }
        self.calls += 1;
        match step {
            "edit" => {
                self.edits += 1;
                self.checked = false;
            }
            "run" => self.checked = true,
            _ => {}
        }
    }

    pub(super) fn evidence(&self, correction: bool) -> Option<String> {
        let recovery = self.failures > 0 && (self.calls >= 2 || self.failures >= 2);
        let involved = self.edits > 0 && self.calls >= 5;
        (self.checked && (recovery || correction || involved)).then(|| {
            self.trace
                .iter()
                .map(|(step, failed)| {
                    if *failed {
                        format!("failure {step}")
                    } else {
                        step.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review(tools: &[&str], correction: bool) -> Option<String> {
        let mut flow = Workflow::default();
        for name in tools {
            flow.observe(name.trim_start_matches('!'), name.starts_with('!'));
        }
        flow.evidence(correction)
    }

    #[test]
    fn direct_api_recovery_triggers_review() {
        for tool in ["edit_file", "write_file"] {
            assert_eq!(
                review(&["!run_command", "read_file", tool, "run_command"], false).as_deref(),
                Some("failure run read edit run")
            );
        }
    }

    #[test]
    fn equivalent_native_and_stock_operations_preserve_order() {
        for tools in [
            ["!Bash", "Read", "MultiEdit", "Bash"],
            ["!bash", "read", "edit", "bash"],
            [
                "!run_command",
                "view_file",
                "replace_file_content",
                "run_command",
            ],
            ["!run_command", "view_file", "write_to_file", "run_command"],
        ] {
            assert_eq!(
                review(&tools, false).as_deref(),
                Some("failure run read edit run")
            );
        }
        assert_eq!(
            review(&["!shell", "shell", "apply_patch", "exec_command"], false).as_deref(),
            Some("failure run run edit run")
        );
        assert!(review(&["shell", "shell", "apply_patch", "shell", "shell"], false).is_some());
        assert!(review(&["grep", "read", "edit", "bash", "read"], false).is_some());
        assert!(review(&["!bash", "!bash", "bash"], false).is_some());
        assert!(review(&["!run_command", "read_file", "run_command"], false).is_some());
        assert!(review(&["read", "edit", "bash"], true).is_some());
        for tools in [
            &[][..],
            &["read"; 40],
            &["shell"; 10],
            &["!edit", "read", "!edit"],
            &["!edit", "read", "edit", "!bash"],
            &["!bash", "read", "edit", "arbitrary-secret"],
            &[
                "read",
                "arbitrary-secret",
                "edit",
                "arbitrary-secret",
                "bash",
            ],
        ] {
            assert!(review(tools, false).is_none());
        }
    }
}
