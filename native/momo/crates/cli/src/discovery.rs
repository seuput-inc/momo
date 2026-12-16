//! `momo agent-context`: what this CLI accepts, as data an agent reads instead of guessing. Every command, flag and
//! positional comes from the tables the parsers read (`args::SPECS`, `momo_checks::cli::LOCAL_SPECS`), never from a
//! second list. When Momo runs, `run` adds what the running app offers: its `momo_app` actions and paired devices.

use serde_json::{Value, json};

use crate::args::{Replaces, SPECS, Scope, Spec, local_spec, spec};

pub const SCHEMA: &str = "momo.agent-context/1";

/// Tools of the agent-control service no command of its own reaches: `momo call TOOL JSON` does.
pub const HOST_TOOL_ONLY: &[&str] = &["momo_find", "momo_room", "momo_skill"];

fn positional(name: &str) -> Value {
    let optional = name.starts_with('[');
    let bare = name.trim_start_matches('[').trim_end_matches(']');
    let repeated = bare.ends_with("...");
    let bare = bare.trim_end_matches("...");
    json!({
        "name": bare,
        "required": !optional,
        "repeatable": repeated,
        "stdin": bare.split('|').any(|part| part == "-"),
    })
}

fn flags_of(spec: &Spec) -> Vec<Value> {
    spec.flags
        .iter()
        .map(|(name, kind)| {
            let mut excludes: Vec<String> = spec
                .exclusive
                .iter()
                .filter_map(|(a, b)| {
                    if a == name {
                        Some(format!("--{b}"))
                    } else if b == name {
                        Some(format!("--{a}"))
                    } else {
                        None
                    }
                })
                .collect();
            let mut file = Value::Null;
            for flag in spec.files {
                let replaced = match flag.replaces {
                    Replaces::Positional(_, positional) => positional.to_owned(),
                    Replaces::Flag(other) => format!("--{other}"),
                };
                if flag.flag == *name {
                    excludes.push(replaced.clone());
                    file = json!({ "replaces": replaced, "stdin": "-", "encoding": "utf-8 (utf-16 with its mark), CRLF read as LF" });
                } else if let Replaces::Flag(other) = flag.replaces
                    && other == *name
                {
                    excludes.push(format!("--{}", flag.flag));
                }
            }
            json!({
                "name": format!("--{name}"),
                "type": kind.name(),
                "repeatable": kind.name() == "string[]",
                "excludes": excludes,
                "file": file,
            })
        })
        .collect()
}

fn paths(name: &str, actions: &[&str]) -> Vec<Vec<String>> {
    if actions.is_empty() {
        vec![vec![name.to_owned()]]
    } else {
        actions
            .iter()
            .map(|action| {
                std::iter::once(name)
                    .chain(action.split_whitespace())
                    .map(str::to_owned)
                    .collect()
            })
            .collect()
    }
}

/// The flags every socket command takes, before or after its own.
const GLOBAL_FLAGS: &[&str] = &["--json", "--socket", "--caller", "--help"];

fn socket_exit_codes() -> Value {
    json!({
        "0": "ok",
        "1": "failed (tool error, agent_blocked, agent_prompt_stalled, timeout, session_gone, events_lost, not_found, ambiguous, request_conflict, request_unknown, request_expired, terminal_closed, disconnected)",
        "2": "usage",
        "3": "Momo not running or refused (reason app_not_running, socket_denied)",
    })
}

fn command(spec: &Spec) -> Value {
    json!({
        "name": spec.name,
        "paths": paths(spec.name, spec.actions),
        "aliases": spec.aliases,
        "usage": format!("momo {}", spec.usage),
        "summary": spec.summary,
        "scope": spec.scope.name(),
        "tool": if spec.tool.is_empty() { Value::Null } else { json!(spec.tool) },
        "positionals": spec.positionals.iter().map(|name| positional(name)).collect::<Vec<_>>(),
        "minPositionals": spec.min,
        "maxPositionals": if spec.max == usize::MAX { Value::Null } else { json!(spec.max) },
        "flags": flags_of(spec),
        "globalFlags": GLOBAL_FLAGS,
        "exitCodes": socket_exit_codes(),
    })
}

/// A checks command: each form with the positionals and flags its parser reads, its own exit codes, and no global
/// flags (it is answered before they are read).
fn local_command(local: &momo_checks::cli::LocalSpec) -> Value {
    let forms: Vec<Value> = local
        .forms
        .iter()
        .map(|form| {
            let mut path = vec![local.name];
            if !form.action.is_empty() {
                path.push(form.action);
            }
            let required = form.positionals.iter().filter(|p| !p.starts_with('[')).count();
            let unbounded = form.positionals.iter().any(|p| p.ends_with("...]"));
            json!({
                "path": path,
                "positionals": form.positionals.iter().map(|name| positional(name)).collect::<Vec<_>>(),
                "minPositionals": required,
                "maxPositionals": if unbounded { Value::Null } else { json!(form.positionals.len()) },
                "flags": form.flags.iter().map(|flag| format!("--{flag}")).collect::<Vec<_>>(),
                "commandTail": form.command_tail,
            })
        })
        .collect();
    json!({
        "name": local.name,
        "paths": paths(local.name, &local.actions()),
        "aliases": [],
        "usage": format!("momo {}", local.usage),
        "summary": local.summary,
        "scope": Scope::Offline.name(),
        "tool": null,
        "forms": forms,
        "flags": local.flags().iter().map(|name| json!({
            "name": format!("--{name}"),
            "type": "boolean",
            "repeatable": false,
            "excludes": [],
            "file": null,
        })).collect::<Vec<_>>(),
        "globalFlags": [],
        "exitCodes": local.exit_codes.iter().map(|(code, meaning)| ((*code).to_owned(), json!(meaning))).collect::<serde_json::Map<_, _>>(),
    })
}

/// The static part of `agent-context`: every command (or only `wanted`, by name or alias), the global flags, exit
/// codes and scopes. `app` is filled by the caller.
pub fn schema(wanted: &[String]) -> Value {
    let mut commands: Vec<Value> = Vec::new();
    if wanted.is_empty() {
        commands.extend(SPECS.iter().map(command));
        commands.extend(momo_checks::cli::LOCAL_SPECS.iter().map(local_command));
    } else {
        for name in wanted {
            if let Some(found) = spec(name) {
                commands.push(command(found));
            } else if let Some(local) = local_spec(name) {
                commands.push(local_command(local));
            }
        }
    }
    json!({
        "schema": SCHEMA,
        "cli": { "name": "momo", "version": env!("CARGO_PKG_VERSION"), "skillsDigest": crate::skills::DIGEST },
        "globalFlags": [
            { "name": "--json", "type": "boolean", "meaning": "print the raw result, or {ok:false,error:{code,message,reason,nextSteps}}" },
            { "name": "--socket", "type": "string", "meaning": "another control socket (MOMO_SOCKET)" },
            { "name": "--caller", "type": "string", "meaning": "a self-declared label for this outside process (MOMO_CALLER); never an identity" },
            { "name": "--help", "type": "boolean", "meaning": "the command's usage" },
        ],
        "exitCodes": socket_exit_codes(),
        "scopes": {
            "offline": "answered by the CLI itself; no running Momo, socket or token",
            "outside-cli": "through the control socket as a self-declared outside caller, with the person's cards for what needs them",
            "bot-only": "through the socket, and only from a bot's chat folder",
            "host-tool-only": "a session's host tool no command names; reach it with `momo call TOOL JSON`",
        },
        "commands": commands,
        "hostToolOnly": HOST_TOOL_ONLY,
        "appConnected": false,
        "app": null,
    })
}

/// `momo_app_list`'s lines (`- <id> [<tier>…] <description>`) as `{id, tier}`.
pub fn app_actions(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("- ")?;
            let (id, rest) = rest.split_once(" [")?;
            let tier = rest.split([']', ',']).next()?;
            (!id.contains(' ')).then(|| json!({ "id": id, "tier": tier }))
        })
        .collect()
}

/// `remote.devices`' lines: this computer's name, the hosts it connects to and the devices that use it.
pub fn devices(text: &str) -> Value {
    let mut this = Value::Null;
    let mut hosts = Vec::new();
    let mut peers = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("This computer: ") {
            this = json!(name);
            continue;
        }
        let (list, rest) = if let Some(rest) = line.strip_prefix("host ") {
            (&mut hosts, rest)
        } else if let Some(rest) = line.strip_prefix("device ") {
            (&mut peers, rest)
        } else {
            continue;
        };
        let Some((id, rest)) = rest.split_once(": ") else {
            continue;
        };
        let (name, state) = match rest.rsplit_once(" (") {
            Some((name, state)) => (name, state.trim_end_matches(')')),
            None => (rest, ""),
        };
        list.push(json!({ "id": id, "name": name, "state": state }));
    }
    json!({ "thisComputer": this, "hosts": hosts, "peers": peers })
}

/// The human form: one line per command.
pub fn text(doc: &Value) -> String {
    let mut out = format!("momo agent-context ({SCHEMA}); --json prints it as data.\n");
    for command in doc["commands"].as_array().into_iter().flatten() {
        out.push_str(&format!(
            "  [{}] {}\n",
            command["scope"].as_str().unwrap_or(""),
            command["usage"].as_str().unwrap_or("")
        ));
    }
    out.push_str(&format!(
        "Host tools only through `momo call`: {}.\n",
        HOST_TOOL_ONLY.join(", ")
    ));
    if doc["appConnected"] == true {
        let app = &doc["app"];
        let actions = app["actions"].as_array().map_or(0, Vec::len);
        let hosts: Vec<String> = app["devices"]["hosts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|host| {
                format!(
                    "{} ({}, {})",
                    host["name"].as_str().unwrap_or(""),
                    host["id"].as_str().unwrap_or(""),
                    host["state"].as_str().unwrap_or("")
                )
            })
            .collect();
        out.push_str(&format!(
            "Momo is running: {actions} app actions (`momo app list`); paired hosts: {}.\n",
            if hosts.is_empty() {
                "none".to_owned()
            } else {
                hosts.join(", ")
            }
        ));
        if let Some(error) = app["error"].as_str() {
            out.push_str(&format!("note: {error}\n"));
        }
    } else {
        out.push_str(&format!(
            "Momo is not reachable ({}): only the static schema above.\n",
            doc["appReason"].as_str().unwrap_or("app_not_running")
        ));
    }
    out
}
