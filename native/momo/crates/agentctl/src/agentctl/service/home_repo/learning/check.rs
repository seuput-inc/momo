//! Extract only a fixed diagnostic and check name. Command arguments,
//! model text and raw output never become proposal fields.
use crate::agentctl::service::text::{check_invocation, shell_command, verifies_work};
use momo_base::sha256_hex;
use serde_json::Value;
use std::path::Path;

pub(super) struct Check {
    pub key: String,
    pub name: &'static str,
    tests: bool,
}

#[derive(Clone, Copy)]
pub(super) struct Diagnostic {
    pub name: &'static str,
    pub advice: &'static str,
}

pub(super) const CORRECTION: Diagnostic = Diagnostic {
    name: "Owner correction",
    advice: "Recheck the corrected behavior against the requested change.",
};

fn check_kind(words: &[&str]) -> Option<(&'static str, bool)> {
    Some(match words {
        ["cargo", "test", ..] => ("cargo test", true),
        ["cargo", "check", ..] => ("cargo check", false),
        ["cargo", "clippy", ..] => ("cargo clippy", false),
        ["cargo", "build", ..] => ("cargo build", false),
        ["cargo", "fmt", args @ ..] if args.contains(&"--check") => ("cargo fmt", false),
        ["bun", "test", ..] => ("bun test", true),
        [
            "bun" | "npm" | "pnpm",
            "run",
            "check" | "check:types" | "typecheck",
            ..,
        ] => ("type check", false),
        ["bun" | "npm" | "pnpm", "run", "check:contracts", ..] => ("contract check", false),
        ["bun" | "npm" | "pnpm", "run", "build", ..] => ("build", false),
        ["npm" | "pnpm", "test", ..] | ["bun" | "npm" | "pnpm", "run", "test", ..] => {
            ("test suite", true)
        }
        ["bunx" | "npx" | "pnpm", "vitest", "run", ..] | ["vitest", "run", ..] => ("vitest", true),
        ["python" | "python3", "-m", "pytest", ..] | ["pytest", ..] => ("pytest", true),
        ["go", "test", ..] => ("go test", true),
        _ => return None,
    })
}

pub(super) fn parse(args: &Value, project: &Path) -> Option<Check> {
    let command = shell_command(args)?;
    // Antigravity's WaitMsBeforeAsync is a threshold. Only the terminal
    // result can tell whether a command finished within that window.
    if command.len() > 1024
        || (!args["WaitMsBeforeAsync"].is_null()
            && args["WaitMsBeforeAsync"].as_f64().is_none_or(|ms| ms < 0.0))
    {
        return None;
    }
    let mut dirs = ["cwd", "Cwd", "workdir"]
        .into_iter()
        .filter_map(|key| args.get(key));
    let cwd = match dirs.next() {
        Some(value) => value.as_str()?,
        None => "",
    };
    let path = Path::new(cwd);
    if dirs.next().is_some()
        || (path.is_absolute() && !path.starts_with(project))
        || (!path.is_absolute() && (cwd.starts_with(['/', '\\']) || cwd.contains(':')))
        || cwd.split(['/', '\\']).any(|part| part == "..")
    {
        return None;
    }

    // The exit of an && chain proves all its steps succeeded, provided
    // every step really runs a check. Bind reruns to the entire invocation.
    let mut name = None;
    let mut tests = false;
    for (index, step) in command.split("&&").enumerate() {
        if !step
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ./_:-=@".contains(&b))
        {
            return None;
        }
        let invocation = check_invocation(step)?;
        let words = invocation.split_whitespace().collect::<Vec<_>>();
        if words.iter().any(|word| {
            word.split('=').any(|value| {
                value.starts_with('/')
                    || value.contains(":/")
                    || value.split('/').any(|segment| segment == "..")
            })
        }) {
            return None;
        }
        if index == 0
            && step.trim_start().starts_with("cd ")
            && matches!(words.as_slice(), ["cd", dir] if !dir.starts_with('-') && !dir.contains([':', '=']))
        {
            continue;
        }
        if !verifies_work(&invocation) {
            return None;
        }
        let (kind, is_test) = check_kind(&words)?;
        name = Some(if name.is_some() { "check chain" } else { kind });
        tests |= is_test;
    }
    Some(Check {
        key: sha256_hex(format!("{cwd}\0{command}").as_bytes()),
        name: name?,
        tests,
    })
}

fn positive_count(output: &str, label: &str) -> bool {
    output.match_indices(label).any(|(at, _)| {
        !output[at + label.len()..].starts_with(char::is_alphanumeric)
            && output[..at]
                .rsplit(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|n| n > 0)
    })
}

impl Check {
    pub(super) fn passed(&self, text: &str) -> bool {
        if text.is_empty()
            || text.contains("test result: failed")
            || text.contains("error[")
            || text.contains("error ts")
            || text.contains("error:")
            || text.contains("timed out")
            || text.contains("permission denied")
            || text.contains("canceled")
            || text.contains("cancelled")
            || text.contains("quarantined failed")
            || [
                " fail",
                " failed",
                " test failed",
                " tests failed",
                " failures",
                " errors",
                " error",
            ]
            .iter()
            .any(|label| positive_count(text, label))
            || text.lines().any(|line| {
                // A command can print passing counts for earlier suites
                // before a later one fails without a final totals line.
                let line = line.trim();
                matches!(
                    line.split_whitespace().next(),
                    Some("fail" | "failed" | "fail:" | "failed:")
                ) || line.starts_with("--- fail:")
                    || line.starts_with("traceback (most recent call last)")
                    || line.ends_with("... failed")
                    || ["exit_code:", "exit code ", "exited with code "]
                        .iter()
                        .any(|prefix| line.strip_prefix(prefix).is_some_and(|n| n.trim() != "0"))
            })
        {
            return false;
        }
        if self.tests {
            [" pass", " passed", " test passed", " tests passed"]
                .iter()
                .any(|label| positive_count(text, label))
                || (self.name == "go test"
                    && text
                        .lines()
                        .any(|line| line.starts_with("ok  ") || line.starts_with("ok\t")))
        } else {
            text.contains("finished ")
                || text.contains("found 0 errors")
                || text.contains("built in ")
                || text.starts_with("exit_code: 0\n")
        }
    }
}

/// Only classify failures reported by the adapter. No part of an unknown
/// diagnostic (which can include secrets and arbitrary output) is copied.
pub(super) fn failure(text: &str) -> Option<Diagnostic> {
    for (marker, name, advice) in [
        (
            "error[e0308]",
            "E0308",
            "Compare the expected and actual Rust types at the failing expression.",
        ),
        (
            "error[e0382]",
            "E0382",
            "Check the first move before reusing the value.",
        ),
        (
            "error[e0502]",
            "E0502",
            "Check for overlapping mutable and immutable borrows.",
        ),
        (
            "error[e0599]",
            "E0599",
            "Check the receiver type and traits in scope.",
        ),
        (
            "error[e0425]",
            "E0425",
            "Check the binding and imports in the failing scope.",
        ),
        (
            "error ts2322",
            "TS2322",
            "Compare the assigned type with the target declaration.",
        ),
        (
            "error ts2339",
            "TS2339",
            "Check the property on each member of the inferred type.",
        ),
        (
            "modulenotfounderror",
            "ModuleNotFoundError",
            "Check the module path and the interpreter used by the test.",
        ),
        (
            "assertion",
            "Assertion failed",
            "Compare the actual value with the expected test behavior.",
        ),
        (
            "failed",
            "Failed check",
            "Reproduce the failing check before changing the code.",
        ),
        (
            "--- fail:",
            "Go test failed",
            "Inspect the failing Go test and its assertions.",
        ),
        (
            "error:",
            "Build error",
            "Inspect the first diagnostic from the failing check.",
        ),
    ] {
        // A nonzero exit can follow a successful suite's "0 failed" summary.
        if text.match_indices(marker).any(|(at, _)| {
            marker != "failed" || text[..at].split_whitespace().next_back() != Some("0")
        }) {
            return Some(Diagnostic { name, advice });
        }
    }
    None
}
