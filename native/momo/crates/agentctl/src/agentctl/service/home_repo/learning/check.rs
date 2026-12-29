//! Extract only a fixed diagnostic and check name. Command arguments,
//! model text and raw output never become proposal fields.
use crate::agentctl::service::text::{
    check_alias, check_directory, check_invocation, plain_check_step, shell_command, verifies_work,
};
use momo_base::sha256_hex;
use momo_checks::check::SessionCommand;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(super) struct Check {
    pub key: String,
    pub name: &'static str,
    pub cwd: PathBuf,
    pub command: Option<SessionCommand>,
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
        ["npm" | "pnpm" | "yarn", "test", ..]
        | ["bun" | "npm" | "pnpm" | "yarn", "run", "test", ..] => ("test suite", true),
        ["bunx" | "npx" | "pnpm" | "yarn", "vitest", ..] | ["vitest", ..] => ("vitest", true),
        ["bunx" | "npx" | "pnpm" | "yarn", "playwright", "test", ..]
        | ["playwright", "test", ..] => ("playwright test", true),
        ["python" | "python3", "-m", "pytest", ..]
        | ["pytest", ..]
        | ["uv", "run", "pytest", ..] => ("pytest", true),
        ["dotnet", "test", ..] => ("dotnet test", true),
        ["dotnet", "build", ..] => ("dotnet build", false),
        ["go", "test", ..] => ("go test", true),
        _ => return None,
    })
}

pub(super) fn parse(args: &Value, project: &Path) -> Option<Check> {
    let raw = shell_command(args)?;
    // Antigravity's WaitMsBeforeAsync is a threshold. Only the terminal
    // result can tell whether a command finished within that window.
    if raw.len() > 1024
        || (!args["WaitMsBeforeAsync"].is_null()
            && args["WaitMsBeforeAsync"].as_f64().is_none_or(|ms| ms < 0.0))
    {
        return None;
    }
    // Keep the exact invocation for reruns. Only the known CLI prefix
    // may be removed before inspecting the remaining command for secrets.
    let canonical = check_alias(&raw).map(|(prefix, _)| raw.replacen(prefix, "momo check ", 1));
    let command = canonical.as_deref().unwrap_or(&raw);
    momo_services::home_repo::curator::check_prose(command).ok()?;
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
    let mut working = project.join(path);
    let mut wrapped = None;
    let suite = if let Some((dir, suite)) = check_directory(command) {
        working.push(dir);
        suite
    } else {
        command
    };
    for step in suite.split("&&") {
        if !plain_check_step(step) {
            return None;
        }
        let invocation = check_invocation(step)?;
        if invocation != step.trim() {
            wrapped = Some(invocation.to_string());
        }
        let mut words = invocation.split_whitespace().collect::<Vec<_>>();
        if let Some(program) = words.first_mut() {
            *program = program.strip_suffix(".exe").unwrap_or(program);
        }
        if words.iter().any(|word| {
            word.split('=').any(|value| {
                value.starts_with('/')
                    || value.contains(":/")
                    || value.split('/').any(|segment| segment == "..")
            })
        }) {
            return None;
        }
        if !verifies_work(&invocation) {
            return None;
        }
        let (kind, is_test) = check_kind(&words)?;
        name = Some(if name.is_some() { "check chain" } else { kind });
        tests |= is_test;
    }
    Some(Check {
        key: sha256_hex(format!("{cwd}\0{raw}").as_bytes()),
        name: name?,
        cwd: working,
        // A wrapped check keeps its stronger CLI receipt. A chain is
        // admissible for native recovery only as one indivisible check.
        command: (!suite.contains("&&")).then(|| match wrapped {
            Some(inner) => SessionCommand::Wrapped(inner),
            None => SessionCommand::Shell(raw.into_owned()),
        }),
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

// libtest prints Rust paths such as `error::cancelled_job` in passing rows.
// Only the exact success row is exempt from scanning those identifiers.
fn passed_rust_test(line: &str) -> bool {
    line.strip_prefix("test ")
        .and_then(|row| row.strip_suffix(" ... ok"))
        .is_some_and(|name| {
            name.split("::").all(|part| {
                !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')
            })
        })
}

impl Check {
    pub(super) fn passed(&self, text: &str, explicit_zero: bool) -> bool {
        if (!explicit_zero && text.is_empty())
            || text.contains("test result: failed")
            || text.contains("build failed")
            || text.contains("compilation failed")
            || text.contains("no tests found")
            || text.contains("no tests ran")
            || (self.name != "go test" && text.contains("no test files"))
            || text.contains("no tests to run")
            || text.contains("no test is available")
            || text.contains("no matching tests")
            || text.contains("no tests collected")
            || labeled_count(text, "failed:")
            || labeled_count(text, "errors:")
            || text.contains("error[")
            || text.contains("error ts")
            || text.contains("timed out")
            || text.contains("permission denied")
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
                if (line.contains("error:")
                    || line.contains("canceled")
                    || line.contains("cancelled"))
                    && !(self.name == "cargo test" && passed_rust_test(line))
                {
                    return true;
                }
                matches!(
                    line.split_whitespace().next(),
                    Some("fail" | "failed" | "fail:" | "failed:")
                ) && !line.starts_with("failed: 0")
                    || line.starts_with("--- fail:")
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
                || labeled_count(text, "passed:")
                || (self.name == "go test"
                    && text
                        .lines()
                        .any(|line| line.starts_with("ok  ") || line.starts_with("ok\t")))
        } else {
            explicit_zero
                || text.contains("finished ")
                || text.contains("build succeeded")
                || text.contains("0 error(s)")
                || text.contains("all checks passed")
                || text.contains("found 0 errors")
                || text.contains("built in ")
                || text.starts_with("exit_code: 0\n")
        }
    }
}

fn labeled_count(output: &str, label: &str) -> bool {
    output.match_indices(label).any(|(at, _)| {
        output[at + label.len()..]
            .trim_start()
            .split(|ch: char| !ch.is_ascii_digit())
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .is_some_and(|n| n > 0)
    })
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
