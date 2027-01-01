//! Closed vocabulary. No tool arguments, results or user text can enter a skill.
pub(super) const LESSONS: [&str; 4] = [
    "When an edit fails, read the current context again. Anchor the smallest replacement to unique surrounding lines, then run the affected check.",
    "After a command fails, isolate the failing step. Read the relevant source before editing, then repeat the same check with the same inputs to confirm recovery.",
    "If a lookup fails, locate the file by a stable symbol or filename. Read the matching section, make the change there and run its focused check.",
    "For a change across several files, search for the definition and its callers first. Read both sides of the contract, update them together and run the checks for each caller.",
];

#[derive(Default)]
pub(super) struct Workflow {
    calls: u16,
    failure: Option<Step>,
    found: bool,
    read: bool,
    shells: u16,
    edited: bool,
    checked: bool,
}

#[derive(Clone, Copy)]
enum Step {
    Find,
    Read,
    Edit,
    Run,
}

impl Workflow {
    pub(super) fn observe(&mut self, tool: &str, failed: bool) {
        let step = match tool {
            "grep" | "find" | "search" | "glob" | "Grep" | "Glob" => Step::Find,
            "read" | "Read" | "read_file" => Step::Read,
            "edit" | "write" | "Edit" | "Write" | "apply_patch" => Step::Edit,
            "bash" | "Bash" | "exec_command" | "shell" => Step::Run,
            _ => return,
        };
        if failed {
            // Require a complete recovery after the last failure.
            *self = Self {
                failure: Some(step),
                ..Default::default()
            };
            return;
        }
        self.calls = self.calls.saturating_add(1);
        match step {
            Step::Find => self.found = true,
            Step::Read => self.read = true,
            Step::Edit => {
                self.edited = self.read || (tool == "apply_patch" && self.shells > 0);
                self.checked = false;
            }
            Step::Run => {
                // Codex emits shell for both lookups and checks. Don't inspect the command.
                if !self.edited && matches!(tool, "shell" | "exec_command") {
                    self.shells = self.shells.saturating_add(1);
                }
                self.checked = self.edited;
            }
        }
    }

    pub(super) fn lesson(&self) -> Option<&'static str> {
        if !self.checked {
            return None;
        }
        match self.failure {
            Some(Step::Edit) => Some(LESSONS[0]),
            Some(Step::Run) => Some(LESSONS[1]),
            Some(Step::Find | Step::Read) if self.found => Some(LESSONS[2]),
            None if (self.found || self.shells >= 2) && self.calls >= 5 => Some(LESSONS[3]),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn review(events: &[&str]) -> Option<&'static str> {
        let mut flow = Workflow::default();
        for tool in events {
            flow.observe(tool.trim_start_matches('!'), tool.starts_with('!'));
        }
        flow.lesson()
    }
    #[test]
    fn learns_only_completed_reusable_workflows() {
        assert_eq!(review(&[]), None);
        assert_eq!(review(&["read"; 40]), None);
        assert_eq!(review(&["!edit", "read", "!edit"]), None);
        assert_eq!(review(&["!edit", "read", "edit", "!bash"]), None);
        let recovery = review(&["!edit", "read", "edit", "bash"]).unwrap();
        assert!(recovery.contains("context"));
        let repair = review(&["!bash", "read", "edit", "bash"]).unwrap();
        assert_ne!(recovery, repair);
        assert!(review(&["grep", "read", "edit", "bash", "read"]).is_some());
        assert!(review(&["!grep", "find", "read", "edit", "bash"]).is_some());
    }
    #[test]
    fn codex_reports_file_reads_as_shell_operations() {
        assert_eq!(
            review(&["!shell", "shell", "apply_patch", "shell"]),
            Some(LESSONS[1])
        );
        assert_eq!(
            review(&["shell", "shell", "apply_patch", "shell", "shell"]),
            Some(LESSONS[3])
        );
        assert_eq!(review(&["shell"; 10]), None);
    }

    #[test]
    fn unknown_calls_cannot_contribute_text_or_count_as_verification() {
        assert_eq!(review(&["!bash", "read", "edit", "arbitrary-secret"]), None);
        assert_eq!(
            review(&[
                "read",
                "arbitrary-secret",
                "edit",
                "arbitrary-secret",
                "bash"
            ]),
            None
        );
    }
}
