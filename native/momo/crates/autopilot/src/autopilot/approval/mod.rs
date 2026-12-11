//! Remaining stock approval cards. The bridge runs the same policy inside omp (autopilot-guard-core.ts).
//! A card may contain prose, a shell transcript, option descriptions or serialized tool input.
mod commands;
mod paths;
mod phrases;
mod shell;

use crate::fs::order::is_js_space;
use paths::{is_inside, normalize_path, resolve_word, write_path_problem};
use serde::Deserialize;
use serde_json::{Value, json};
use shell::parse_shell;
use std::collections::HashSet;

struct Scope {
    root: String,
    paths: bool,
    child: bool,
    release_scope: bool,
    remote: String,
    default_branch: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    role: Role,
    root: String,
    ship: Ship,
    one_shot_release: bool,
    default_branch: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    Parent,
    Child,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Ship {
    auto_release: Release,
    remote: String,
}

#[derive(Deserialize)]
struct Release {
    on: bool,
}

impl From<Run> for Scope {
    fn from(run: Run) -> Self {
        let child = matches!(run.role, Role::Child);
        Self {
            root: normalize_path(&run.root, "/"),
            paths: true,
            child,
            // Both local and automatic push leave pushes to the runtime.
            release_scope: !child && (run.ship.auto_release.on || run.one_shot_release),
            remote: run.ship.remote,
            default_branch: run.default_branch,
        }
    }
}

fn assignment(word: &str) -> Option<&str> {
    let (key, _) = word.split_once('=')?;
    let mut bytes = key.bytes();
    (bytes
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some(key)
}

fn git_override(word: &str) -> Option<String> {
    let key = assignment(word)?;
    let config = key.strip_prefix("GIT_CONFIG").is_some_and(|rest| {
        rest.bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    });
    (config
        || matches!(
            key,
            "GIT_DIR"
                | "GIT_WORK_TREE"
                | "GIT_SSH"
                | "GIT_SSH_COMMAND"
                | "GIT_EXEC_PATH"
                | "GIT_ASKPASS"
                | "GIT_PROXY_COMMAND"
                | "GIT_INDEX_FILE"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
                | "GIT_NAMESPACE"
        ))
    .then(|| format!("{key} would redirect or reconfigure git"))
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn unwrap(mut argv: &[String]) -> Result<&[String], String> {
    for _ in 0..16 {
        while argv.first().is_some_and(|w| {
            matches!(
                w.as_str(),
                "if" | "then"
                    | "else"
                    | "elif"
                    | "fi"
                    | "do"
                    | "done"
                    | "while"
                    | "until"
                    | "!"
                    | "{"
                    | "}"
                    | "time"
                    | "case"
                    | "esac"
                    | "for"
                    | "in"
                    | "select"
                    | "coproc"
            )
        }) {
            argv = &argv[1..];
        }
        while let Some(word) = argv.first().filter(|w| assignment(w).is_some()) {
            if let Some(reason) = git_override(word) {
                return Err(reason);
            }
            argv = &argv[1..];
        }
        let Some((head, args)) = argv.split_first() else {
            break;
        };
        let wrapper = basename(head);
        match wrapper {
            "sudo" | "doas" | "su" => return Err("privilege escalation is not allowed".into()),
            "env" | "command" | "builtin" | "exec" | "nohup" | "setsid" | "caffeinate"
            | "stdbuf" | "ionice" | "chronic" | "unbuffer" | "nice" | "timeout" | "xargs"
            | "watch" => {}
            _ => break,
        }
        argv = args;
        while let Some((flag, tail)) = argv.split_first() {
            if !flag.starts_with('-') && !(wrapper == "env" && assignment(flag).is_some()) {
                break;
            }
            if wrapper == "env"
                && let Some(reason) = git_override(flag)
            {
                return Err(reason);
            }
            let valued = match wrapper {
                "env" => matches!(flag.as_str(), "-u" | "-C" | "-S"),
                "nice" => flag == "-n",
                "timeout" => matches!(flag.as_str(), "-s" | "-k"),
                "xargs" => matches!(
                    flag.as_str(),
                    "-I" | "-n" | "-i" | "-P" | "-L" | "-d" | "-E" | "-s" | "-a"
                ),
                "watch" => matches!(flag.as_str(), "-n" | "-d"),
                _ => false,
            };
            argv = if valued {
                tail.get(1..).unwrap_or_default()
            } else {
                tail
            };
        }
        if wrapper == "timeout" {
            argv = argv.get(1..).unwrap_or_default();
        }
    }
    Ok(argv)
}

const DEPTH_REASON: &str = "the command is nested too deeply to verify";
fn too_deep(argv: &[String]) -> bool {
    argv.first().is_some_and(|word| word == shell::TOO_DEEP)
}

fn check_script(src: &str, scope: &Scope, cwd: &mut String, depth: usize) -> Option<String> {
    for cmd in parse_shell(src, depth) {
        if too_deep(&cmd.argv) {
            return Some(DEPTH_REASON.into());
        }
        if scope.paths {
            for target in cmd.redirects {
                if let Some(problem) = write_path_problem(&target, cwd, &scope.root, true) {
                    return Some(format!("redirecting output: {problem}"));
                }
            }
        }
        if let Some(reason) = check_command(&cmd.argv, &cmd.heredocs, scope, cwd, depth) {
            return Some(reason);
        }
    }
    None
}

// Walk find's nested argv on the heap. Its -exec has a private cwd and is checked before find's write targets.
fn check_command(
    mut words: &[String],
    mut docs: &[String],
    scope: &Scope,
    cwd: &mut String,
    mut depth: usize,
) -> Option<String> {
    let mut outer = Vec::new();
    let mut inner_cwd = None;
    loop {
        let dir = inner_cwd.as_mut().unwrap_or(cwd);
        let argv = match unwrap(words) {
            Ok(argv) => argv,
            Err(reason) => return Some(reason),
        };
        let Some((head, args)) = argv.split_first() else {
            break;
        };
        let name = basename(head);
        if matches!(name, "cd" | "pushd") {
            *dir = resolve_word(args.first().map_or("~", String::as_str), dir)
                .unwrap_or_else(|| "\0unresolvable".into());
            break;
        }
        let heredoc = docs.join("\n");
        if matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish") {
            let flag = argv.iter().position(|arg| {
                arg.strip_prefix('-')
                    .is_some_and(|s| s.bytes().all(|c| c.is_ascii_alphabetic()) && s.contains('c'))
            });
            if let Some(script) = flag
                .and_then(|i| argv.get(i + 1))
                .map(String::as_str)
                .or_else(|| (!heredoc.is_empty()).then_some(heredoc.as_str()))
            {
                if let Some(reason) = check_script(script, scope, dir, depth + 1) {
                    return Some(reason);
                }
            } else if let Some(script) = args
                .iter()
                .find(|a| !a.starts_with('-'))
                .filter(|a| !a.is_empty())
            {
                return Some(format!(
                    "running the script \"{script}\" cannot be verified"
                ));
            }
            break;
        }
        if name == "eval" {
            if let Some(reason) = check_script(&args.join(" "), scope, dir, depth + 1) {
                return Some(reason);
            }
            break;
        }
        if matches!(name, "source" | ".") {
            return Some("sourcing a file cannot be verified".into());
        }
        if matches!(
            name,
            "python"
                | "node"
                | "bun"
                | "deno"
                | "perl"
                | "ruby"
                | "php"
                | "osascript"
                | "pwsh"
                | "powershell"
                | "lua"
                | "tsx"
                | "ts-node"
        ) || name
            .strip_prefix("python")
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
        {
            let code = std::iter::once(heredoc.as_str())
                .filter(|s| !s.is_empty())
                .chain(
                    args.iter()
                        .map(String::as_str)
                        .filter(|s| s.contains(is_js_space)),
                )
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(reason) = phrases::scan(&code, scope) {
                return Some(reason.into());
            }
        }
        if matches!(name, "ssh" | "scp" | "sftp") {
            return Some(format!("{name} reaches outside the worktree"));
        }
        if let Some(reason) = commands::command(name, argv, scope, dir) {
            return Some(reason);
        }
        if name == "find"
            && let Some(exec) = argv
                .iter()
                .position(|a| matches!(a.as_str(), "-exec" | "-execdir" | "-ok"))
        {
            outer.push((argv, dir.clone()));
            let rest = &argv[exec + 1..];
            let end = rest
                .iter()
                .position(|a| matches!(a.as_str(), ";" | "+" | "\\;"))
                .unwrap_or(rest.len());
            words = &rest[..end];
            if too_deep(words) {
                return Some(DEPTH_REASON.into());
            }
            docs = &[];
            inner_cwd = Some(dir.clone());
            depth += 1;
            continue;
        }
        if let Some(reason) = paths::writer_command(name, argv, scope, dir) {
            return Some(reason);
        }
        break;
    }
    outer
        .into_iter()
        .rev()
        .find_map(|(argv, dir)| paths::writer_command("find", argv, scope, &dir))
}

fn find_ban_violation(text: &str, scope: &Scope) -> Option<String> {
    let mut seen = HashSet::new();
    let mut scan = |s: &str| {
        if !seen.insert(s.to_owned()) {
            return None;
        }
        phrases::scan(s, scope)
            .map(str::to_owned)
            .or_else(|| check_script(s, scope, &mut scope.root.clone(), 0))
    };
    if let Some(reason) = scan(text) {
        return Some(reason);
    }
    for line in text.split('\n') {
        let trim = line.trim_start_matches(is_js_space);
        let candidate = ["$", ">", "bash", "command", "cmd"]
            .iter()
            .find_map(|prefix| {
                trim.get(..prefix.len())
                    .filter(|s| s.eq_ignore_ascii_case(prefix))
                    .map(|_| {
                        trim[prefix.len()..].trim_start_matches(|c| c == ':' || is_js_space(c))
                    })
            });
        if let Some(reason) = scan(candidate.unwrap_or(line)) {
            return Some(reason);
        }
    }
    phrases::command_strings(text).find_map(|command| scan(&command))
}

// The event owner recognizes stock's select via the page-shared approvalChoices. Only its one-call label crosses
// the wire (never a folder, session or permanent grant). A missing or unrecognized choice is a denial.
#[derive(Deserialize)]
pub(super) struct Approval {
    request: Value,
    run: Run,
    once: Option<Once>,
}

#[derive(Deserialize)]
enum Once {
    Approve,
    #[serde(rename = "Approve Once")]
    ApproveOnce,
}

pub(super) fn decide(approval: Approval) -> Value {
    let req = approval.request;
    let Some((choice, title)) = approval
        .once
        .zip(
            req["title"]
                .as_str()
                .and_then(|s| s.strip_prefix("Allow tool:")),
        )
        .filter(|_| req["method"] == "select")
    else {
        return json!({"answer":"Deny","reason":"not an approval card"});
    };
    let mut text = title.trim_start_matches(is_js_space).to_owned();
    if let Some(details) = req["optionDetails"].as_array() {
        for detail in details {
            if let Some(description) = detail["description"].as_str().filter(|s| !s.is_empty()) {
                text.push('\n');
                text.push_str(description);
            }
        }
    }
    if let Some(reason) = find_ban_violation(&text, &approval.run.into()) {
        return json!({"answer":"Deny","reason":reason});
    }
    let label = match choice {
        Once::Approve => "Approve",
        Once::ApproveOnce => "Approve Once",
    };
    json!({"answer":label})
}

#[derive(Deserialize)]
pub(super) struct Question {
    request: Value,
}

pub(super) fn answer_question(Question { request }: Question) -> Value {
    let mut response = json!({"type":"extension_ui_response","id":request["id"]});
    let answers = request["questions"]
        .as_array()
        .filter(|questions| request["method"] == "ask" && !questions.is_empty())
        .and_then(|questions| {
            questions
                .iter()
                .map(|q| {
                    let index = usize::try_from(q["recommended"].as_u64()?).ok()?;
                    let label = q["options"].get(index)?.get("label")?.as_str()?;
                    Some(json!({"id":q["id"],"selectedOptions":[label]}))
                })
                .collect::<Option<Vec<_>>>()
        });
    if let Some(answers) = answers {
        response["answers"] = json!(answers);
    } else {
        response["cancelled"] = json!(true);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    // text, local parent, one-shot release parent, child during a release. Captured from findBanViolation;
    // the TS suite also checks the live bridge against these cases and the core's actual RPC.
    type Row = (String, Option<String>, Option<String>, Option<String>);

    fn run(child: bool, one_shot: bool, release: bool) -> Value {
        json!({"role":if child {"child"} else {"parent"}, "root":"/work/repo-autopilot", "defaultBranch":"main",
            "ship":{"remote":"origin","autoRelease":{"on":release}}, "oneShotRelease":one_shot})
    }

    #[test]
    fn captured_cards_and_reasons() {
        let rows: Vec<Row> = serde_json::from_str(include_str!("captured-cards.json")).unwrap();
        for (text, local, release, child) in rows {
            for (run, expected) in [
                (run(false, false, false), &local),
                (run(false, true, false), &release),
                (run(false, false, true), &release),
                (run(true, true, true), &child),
            ] {
                let input = serde_json::from_value(
                    json!({"request":{"method":"select","title":format!("Allow tool: {text}")},
                    "run":run, "once":"Approve"}),
                )
                .unwrap();
                let answer = if let Some(reason) = expected {
                    json!({"answer":"Deny", "reason":reason})
                } else {
                    json!({"answer":"Approve"})
                };
                assert_eq!(decide(input), answer, "{text:?} in {run}");
            }
        }
    }

    #[test]
    fn only_grants_the_one_call_option_and_checks_descriptions() {
        let mut params = json!({"request":{"method":"select","title":"Allow tool: edit"}, "once":"Approve Once","run":run(false,false,false)});
        assert_eq!(
            decide(serde_json::from_value(params.clone()).unwrap()),
            json!({"answer":"Approve Once"})
        );
        params["request"]["optionDetails"] =
            json!([{},{"description":""},{"description":"sudo id"}]);
        assert_eq!(
            decide(serde_json::from_value(params.clone()).unwrap()),
            json!({"answer":"Deny","reason":"privilege escalation is not allowed"})
        );
        params["once"] = Value::Null;
        assert_eq!(
            decide(serde_json::from_value(params).unwrap()),
            json!({"answer":"Deny","reason":"not an approval card"})
        );
    }

    #[test]
    fn questions_require_a_recommendation_for_every_answer() {
        let mut request = json!({"id":"q","method":"ask","questions":[{"id":"a","recommended":1,"options":[{"label":"one"},{"label":"two"}]}]});
        assert_eq!(
            answer_question(Question {
                request: request.clone()
            }),
            json!({"id":"q","type":"extension_ui_response","answers":[{"id":"a","selectedOptions":["two"]}]})
        );
        for recommended in [Value::Null, json!(-1), json!(2)] {
            request["questions"][0]["recommended"] = recommended;
            assert_eq!(
                answer_question(Question {
                    request: request.clone()
                }),
                json!({"id":"q","type":"extension_ui_response","cancelled":true})
            );
        }
        request["questions"] = json!([]);
        for method in ["ask", "confirm", "select", "editor", "input"] {
            request["method"] = json!(method);
            assert_eq!(
                answer_question(Question {
                    request: request.clone()
                }),
                json!({"id":"q","type":"extension_ui_response","cancelled":true})
            );
        }
    }
}
