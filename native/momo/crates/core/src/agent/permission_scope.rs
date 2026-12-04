//! What a turn under a host-issued [`TurnPermissionScope`] may run. One policy for every boundary that holds it:
//! `resources/gui-bridge/turn-scope-policy.json`, which omp's bridge reads too (`gui-bridge/turn-scope.ts`, its
//! `tool_call` guard), the direct API's tool loop (`backends/direct_api.rs`) and the core's control-tool boundary
//! (`agentctl::service::AgentControl::run`). Both sides check the cases in `permission_scope_cases.json`.
//!
//! [`TurnPermissionScope::ReadOnlyLookAround`] lets a turn read (files, searches, a short list of read-only
//! `git`/`gh` commands without any shell operator, redirection or substitution) and record the bot's suggestions;
//! every write, mutating command, external post, worker launch and anything not named is refused.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use super::types::TurnPermissionScope;

const POLICY_JSON: &str =
    include_str!("../../../../../../resources/gui-bridge/turn-scope-policy.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Policy {
    scope: String,
    refusal: String,
    read_tools: Vec<String>,
    shell_tools: Vec<String>,
    shell_commands: Vec<Vec<String>>,
    shell_args_refused: Vec<String>,
    /// A control tool and the actions it may take (`None`: any, it only reads).
    control_tools: BTreeMap<String, Option<Vec<String>>>,
}

fn policy() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(|| {
        let policy: Policy = serde_json::from_str(POLICY_JSON).expect("turn-scope-policy.json");
        assert_eq!(
            policy.scope,
            TurnPermissionScope::ReadOnlyLookAround.name(),
            "turn-scope-policy.json names another scope"
        );
        policy
    })
}

/// The words a refused call gets, naming what was refused.
pub fn refusal(what: &str) -> String {
    policy().refusal.replace("{what}", what)
}

/// Why `scope` refuses the tool call `tool` with `input`; None when it may run.
pub fn tool_refusal(scope: TurnPermissionScope, tool: &str, input: &Value) -> Option<String> {
    match scope {
        TurnPermissionScope::ReadOnlyLookAround => {
            let policy = policy();
            if policy.read_tools.iter().any(|name| name == tool) {
                return None;
            }
            if policy.shell_tools.iter().any(|name| name == tool) {
                let command = input.get("command").and_then(Value::as_str).unwrap_or("");
                return (!read_only_command(command))
                    .then(|| refusal(&format!("the command `{}`", one_line(command))));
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
        TurnPermissionScope::ReadOnlyLookAround => {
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

fn one_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(80).collect::<String>())
    } else {
        line
    }
}

/// The words of a POSIX shell command line, or None when it holds anything but plain words: an operator, a
/// redirection, a substitution, an escape or an unclosed quote. Single quotes take everything literally; double
/// quotes refuse `$`, `` ` `` and `\`, which expand there.
fn plain_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        inner => word.push(inner),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '$' | '`' | '\\' => return None,
                        inner => word.push(inner),
                    }
                }
            }
            ';' | '&' | '|' | '<' | '>' | '(' | ')' | '$' | '`' | '\\' | '\n' | '\r' | '{'
            | '}' | '*' | '?' | '~' | '#' | '!' => return None,
            other => {
                in_word = true;
                word.push(other);
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// Whether `command` is one of the policy's read-only commands, given as plain words.
pub fn read_only_command(command: &str) -> bool {
    let policy = policy();
    let Some(words) = plain_words(command) else {
        return false;
    };
    let listed = policy.shell_commands.iter().any(|prefix| {
        words.len() >= prefix.len() && prefix.iter().zip(&words).all(|(want, got)| want == got)
    });
    listed
        && !words.iter().any(|word| {
            policy.shell_args_refused.iter().any(|refused| {
                word == refused
                    || word
                        .strip_prefix(refused.as_str())
                        .is_some_and(|rest| rest.starts_with('='))
            })
        })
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

    /// The cases omp's bridge checks too (`resources/gui-bridge/turn-scope.test.ts`).
    #[test]
    fn the_read_only_look_around_scope_allows_reads_and_suggestions_only() {
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("permission_scope_cases.json")).unwrap();
        assert!(cases.len() > 30);
        for case in cases {
            let refused = tool_refusal(
                TurnPermissionScope::ReadOnlyLookAround,
                &case.tool,
                &case.input,
            );
            assert_eq!(
                refused.is_none(),
                case.allowed,
                "{} {}: {refused:?}",
                case.tool,
                case.input
            );
            if let Some(reason) = refused {
                assert!(reason.contains("read_only_look_around"), "{reason}");
            }
        }
    }

    #[test]
    fn a_refusal_names_what_was_refused() {
        let reason = tool_refusal(
            TurnPermissionScope::ReadOnlyLookAround,
            "momo_session_open",
            &json!({}),
        )
        .unwrap();
        assert!(reason.contains("momo_session_open"), "{reason}");
        let reason = control_refusal(
            TurnPermissionScope::ReadOnlyLookAround,
            "momo_item",
            Some("done"),
        )
        .unwrap();
        assert!(reason.contains("momo_item done"), "{reason}");
    }
}
