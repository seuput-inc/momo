//! What a turn under a host-issued [`TurnPermissionScope`] may run. One policy for every boundary that holds it:
//! `resources/gui-bridge/turn-scope-policy.json`, which omp's bridge reads too (`gui-bridge/turn-scope.ts`, its
//! `tool_call` guard), the direct API's tool loop (`backends/direct_api.rs`) and the core's control-tool boundary
//! (`agentctl::service::AgentControl::run`). Both sides check the cases in `permission_scope_cases.json`.
//!
//! [`TurnPermissionScope::MemoryUpkeep`] lets a turn read (files, searches, read-only LSP queries, a short list
//! of `git`/`gh` commands in their safe form with no character a shell or `cmd.exe` interprets) and propose checked
//! memory changes; every write, mutating command, external post, worker launch and anything not named is refused.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

pub use super::shell_commands::read_only_command;
use super::types::TurnPermissionScope;
use crate::autopilot::guard::AutopilotToolGuard;

/// A plan can launch sessions or merge outside the guarded worktree. Keep it out of both
/// the Direct API catalog and actual calls for a turn with an Autopilot guard.
pub(crate) fn autopilot_refusal(
    guard: &AutopilotToolGuard,
    tool: &str,
    input: &Value,
) -> Option<String> {
    if tool == "momo_ptc" {
        return Some("Blocked by autopilot: momo_ptc can act outside the worktree.".into());
    }
    guard.tool_refusal(tool, input)
}

const POLICY_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/turn-scope-policy.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    scope: String,
    refusal: String,
    /// How the read-only commands are written, added to a refused command's words.
    shell_hint: String,
    read_tools: Vec<String>,
    /// A tool that both reads and writes, by its `action`: the actions that only read, and arguments that write.
    action_tools: BTreeMap<String, ActionTool>,
    shell_tools: Vec<String>,
    /// A control tool and the actions it may take (`None`: any, it only reads).
    control_tools: BTreeMap<String, Option<Vec<String>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ActionTool {
    actions: Vec<String>,
    refused_args: Vec<String>,
}

fn policy() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        let policy: Policy = serde_json::from_str(POLICY_JSON).expect("turn-scope-policy.json");
        assert_eq!(
            policy.scope,
            TurnPermissionScope::MemoryUpkeep.name(),
            "turn-scope-policy.json names another scope"
        );
        policy
    })
}

/// The words a refused call gets, naming what was refused.
pub fn refusal(what: &str) -> String {
    policy().refusal.replace("{what}", what)
}

/// Names with at least one allowed operation. A concrete call still needs the argument checks below.
pub(crate) fn offers(scope: TurnPermissionScope, tool: &str) -> bool {
    match scope {
        TurnPermissionScope::MemoryUpkeep => {
            let policy = policy();
            policy
                .read_tools
                .iter()
                .chain(&policy.shell_tools)
                .any(|name| name == tool)
                || policy.action_tools.contains_key(tool)
                || policy.control_tools.contains_key(tool)
        }
    }
}

/// Why `scope` refuses the tool call `tool` with `input`; None when it may run.
pub fn tool_refusal(scope: TurnPermissionScope, tool: &str, input: &Value) -> Option<String> {
    match scope {
        TurnPermissionScope::MemoryUpkeep => {
            let policy = policy();
            if policy.read_tools.iter().any(|name| name == tool) {
                return None;
            }
            if let Some(gated) = policy.action_tools.get(tool) {
                let action = input.get("action").and_then(Value::as_str);
                let reads = action.is_some_and(|action| gated.actions.iter().any(|a| a == action));
                let writes = gated.refused_args.iter().any(|arg| {
                    input
                        .get(arg)
                        .is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
                });
                return (!reads || writes).then(|| {
                    refusal(&match action {
                        Some(action) => format!("{tool} {action}"),
                        None => tool.to_owned(),
                    })
                });
            }
            if policy.shell_tools.iter().any(|name| name == tool) {
                let command = input.get("command").and_then(Value::as_str).unwrap_or("");
                return (!read_only_command(command)).then(|| {
                    format!(
                        "{} {}",
                        refusal(&format!("the command `{}`", one_line(command))),
                        policy.shell_hint
                    )
                });
            }
            control_refusal(scope, tool, input.get("action").and_then(Value::as_str))
        }
    }
}

/// Why `scope` refuses the control tool `tool` with `action`; None when it may run. Which bot it acts for is the
/// caller's to check (`AgentControl::run`).
pub fn control_refusal(
    scope: TurnPermissionScope,
    tool: &str,
    action: Option<&str>,
) -> Option<String> {
    match scope {
        TurnPermissionScope::MemoryUpkeep => {
            let allowed = match policy().control_tools.get(tool) {
                Some(None) => true,
                Some(Some(actions)) => {
                    action.is_some_and(|action| actions.iter().any(|a| a == action))
                }
                None => false,
            };
            (!allowed).then(|| {
                refusal(&match action {
                    Some(action) => format!("{tool} {action}"),
                    None => tool.to_owned(),
                })
            })
        }
    }
}

/// The arguments a tool call `scope` lets run executes with: a shell command gets [`read_only_shell_env`]
/// (`READ_ONLY_ENV_ARG`), whatever the model sent.
pub fn scoped_arguments(scope: Option<TurnPermissionScope>, tool: &str, input: &Value) -> Value {
    let mut input = input.clone();
    if scope.is_some()
        && policy().shell_tools.iter().any(|name| name == tool)
        && let Some(fields) = input.as_object_mut()
    {
        fields.insert(READ_ONLY_ENV_ARG.to_owned(), Value::Bool(true));
    }
    input
}

/// The argument that has a direct API's `run_command` run with [`read_only_shell_env`].
pub const READ_ONLY_ENV_ARG: &str = "momo_read_only_env";

/// What a command under a read-only scope runs with, besides the words the policy allows: git takes no lock, runs no
/// external diff, fsmonitor hook or system config, and Windows finds no program in the working folder first.
pub fn read_only_shell_env() -> &'static [(&'static str, &'static str)] {
    &[
        ("GIT_OPTIONAL_LOCKS", "0"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_PAGER", "cat"),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.fsmonitor"),
        ("GIT_CONFIG_VALUE_0", "false"),
        ("GIT_CONFIG_KEY_1", "diff.external"),
        ("GIT_CONFIG_VALUE_1", ""),
        ("NoDefaultCurrentDirectoryInExePath", "1"),
    ]
}

/// Variables a command under a read-only scope runs without.
pub const READ_ONLY_ENV_REMOVED: &[&str] = &[
    "GIT_EXTERNAL_DIFF",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_CONFIG_PARAMETERS",
    "GIT_EXEC_PATH",
];

fn one_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(80).collect::<String>())
    } else {
        line
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(Deserialize)]
    struct Case {
        tool: String,
        input: Value,
        allowed: bool,
    }

    /// The cases omp's bridge checks too (`src/main/bridge-turn-scope.test.ts`).
    #[test]
    fn the_memory_upkeep_scope_allows_reads_and_memory_changes_only() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("permission_scope_cases.json")).unwrap();
        assert!(cases.len() > 30);
        for case in cases {
            let refused = tool_refusal(TurnPermissionScope::MemoryUpkeep, &case.tool, &case.input);
            assert_eq!(
                refused.is_none(),
                case.allowed,
                "{} {}: {refused:?}",
                case.tool,
                case.input
            );
            if let Some(reason) = refused {
                assert!(reason.contains("memory_upkeep"), "{reason}");
            }
        }
    }

    #[test]
    fn a_refusal_names_what_was_refused() {
        let reason = tool_refusal(
            TurnPermissionScope::MemoryUpkeep,
            "momo_session_open",
            &json!({}),
        )
        .unwrap();
        assert!(reason.contains("momo_session_open"), "{reason}");
        let reason =
            control_refusal(TurnPermissionScope::MemoryUpkeep, "momo_item", Some("done")).unwrap();
        assert!(reason.contains("momo_item done"), "{reason}");
    }
}
