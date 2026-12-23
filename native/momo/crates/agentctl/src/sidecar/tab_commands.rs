//! What main's GUI-side commands for a tab (`src/main/local/`) decide before they send anything: whether a slash
//! command is one of the spawn's stock builtins (`slash.ts`), whether a prompt was a person's own and joins the running
//! turn (`prompt-origin.ts`), and how a `set_goal` reads and a stock goal result shows (`modes.ts`). Pure: main keeps
//! the spawn's bridge, the sends and their order (§1.3c), and asks these with what it read. Main's own door into the
//! bridge's desktop slot module (`desktop_slot_bridge`, `desktop-slot.ts`) asks which methods pass it.
//!
//! Methods: `tabCommands.slash {line, commands, version}` → `{message}`, refusing `unsupported` when the spawn's
//! `get_available_commands` lists no such builtin; `tabCommands.typedNote {command, running}` → `{text, steer}` or
//! null; `tabCommands.goalPlan {command}` → what a `set_goal` asks; `tabCommands.goalState {result}` →
//! `{state, timed}`, the GUI's flat goal state and whether the bridge's time limit belongs on it;
//! `tabCommands.desktopSlotBridge {method}` → `{method}`, refusing `invalid_method` for anything but the slot's grant
//! and revoke (`resources/gui-bridge/desktop-slot.ts`), before the bridge is contacted.

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::agentctl::service::js;
use crate::agentctl::service::wrap::parse_agent_message;
use crate::json::truthy;
use crate::server::{Fault, Registry, Reply};

pub(super) fn register(registry: &mut Registry) {
    momo_base::handle!(registry, "tabCommands.slash", |call| async move {
        let params: SlashParams = call.params()?;
        Reply::json(&json!({ "message": slash(&params)? }))
    });
    momo_base::handle!(registry, "tabCommands.typedNote", |call| async move {
        let params: TypedParams = call.params()?;
        Reply::json(&typed_note(&params.command, params.running))
    });
    momo_base::handle!(registry, "tabCommands.goalPlan", |call| async move {
        let params: CommandParams = call.params()?;
        Reply::json(&goal_plan(&params.command)?)
    });
    momo_base::handle!(registry, "tabCommands.goalState", |call| async move {
        let params: ResultParams = call.params()?;
        Reply::json(&goal_state(&params.result))
    });
    momo_base::handle!(
        registry,
        "tabCommands.desktopSlotBridge",
        |call| async move {
            let params: MethodParams = call.params()?;
            Reply::json(&json!({ "method": desktop_slot_method(params.method.as_ref())? }))
        }
    );
}

#[derive(Deserialize)]
struct MethodParams {
    #[serde(default)]
    method: Option<Value>,
}

/// The bridge methods main calls on a tab's desktop slot module; a renderer or device never reaches any other.
const DESKTOP_SLOT_METHODS: [&str; 2] = ["desktop_slot.grant", "desktop_slot.revoke"];

fn desktop_slot_method(method: Option<&Value>) -> Result<&str, Fault> {
    match method {
        Some(Value::String(name)) if DESKTOP_SLOT_METHODS.contains(&name.as_str()) => Ok(name),
        other => {
            // JS `String(method)`, as the refusal always read.
            let shown = match other {
                None => "undefined".to_owned(),
                Some(Value::String(name)) => name.clone(),
                Some(Value::Object(_)) => "[object Object]".to_owned(),
                Some(value) => value.to_string(),
            };
            Err(Fault::new(
                "invalid_method",
                format!("{shown} is not a desktop slot method."),
            ))
        }
    }
}

#[derive(Deserialize)]
struct SlashParams {
    line: String,
    #[serde(default)]
    commands: Value,
    version: String,
}

#[derive(Deserialize)]
struct TypedParams {
    command: Value,
    running: bool,
}

#[derive(Deserialize)]
struct CommandParams {
    command: Value,
}

#[derive(Deserialize)]
struct ResultParams {
    result: Value,
}

/// `/name args` → `name`: stock's parser ends the name at whitespace or `:`.
fn slash_name(line: &str) -> Option<&str> {
    let name = js::trim(line)
        .strip_prefix('/')?
        .split(|c: char| js::is_space(c) || c == ':')
        .next()?;
    (!name.is_empty()).then_some(name)
}

/// The builtin names and aliases a spawn's `get_available_commands` lists: any other name would reach the model as a
/// prompt.
fn is_builtin(commands: &Value, name: &str) -> bool {
    commands.as_array().into_iter().flatten().any(|command| {
        command["source"] == "builtin"
            && (command["name"] == name
                || command["aliases"]
                    .as_array()
                    .is_some_and(|aliases| aliases.iter().any(|alias| alias == name)))
    })
}

/// The line to send as stock's `prompt`, when its name is one of this omp's builtins.
fn slash(params: &SlashParams) -> Result<String, Fault> {
    let Some(name) = slash_name(&params.line) else {
        return Err(Fault::new(
            "invalid_params",
            format!("Not a slash command: {}", params.line),
        ));
    };
    if !is_builtin(&params.commands, name) {
        // omp 19.7.1 replaced /reload-plugins with the cache-preserving form of /reload.
        if params.line == "/reload-plugins" && is_builtin(&params.commands, "reload") {
            return Ok("/reload keep".to_owned());
        }
        return Err(Fault::new(
            "unsupported",
            format!("omp {} has no /{name} command", params.version),
        ));
    }
    Ok(js::trim(&params.line).to_owned())
}

/// What the bridge is told of a prompt, steer or follow-up a person typed: its text, and whether it joins the running
/// turn (`streamingBehavior` says what stock does *if* busy; `running` is the tab's state as the caller sampled it).
/// Null for anything else: an agent's wrapped message, a retry, a command without text.
pub fn typed_note(command: &Value, running: bool) -> Value {
    let kind = command["type"].as_str().unwrap_or("");
    let Some(text) = command["message"].as_str() else {
        return Value::Null;
    };
    if !matches!(kind, "prompt" | "steer" | "follow_up") || parse_agent_message(text).is_some() {
        return Value::Null;
    }
    let steer =
        kind == "steer" || (kind == "prompt" && command["streamingBehavior"] == "steer" && running);
    json!({ "text": text, "steer": steer })
}

/// What a `set_goal` asks: `{action}` (pause, resume or drop), `{objective, …}` (a new or replacing objective, with the
/// message its first turn sends and whether a skipped one is reported), or `{limits}` (a budget or time limit edit).
/// `timeLimitMinutes` is a number, null (no limit) or absent (unchanged).
fn goal_plan(command: &Value) -> Result<Value, Fault> {
    if let Some(action @ ("pause" | "resume" | "drop")) = command["action"].as_str() {
        return Ok(json!({ "kind": "action", "action": action }));
    }
    let objective = command["objective"].as_str().map(js::trim).unwrap_or("");
    let time_limit = match &command["timeLimitMinutes"] {
        limit @ (Value::Number(_) | Value::Null) if command.get("timeLimitMinutes").is_some() => {
            Some(limit.clone())
        }
        _ => None,
    };
    let mut plan = Map::new();
    if let Some(limit) = time_limit {
        plan.insert("timeLimitMinutes".into(), limit);
    }
    if !objective.is_empty() {
        if command["tokenBudget"].is_number() {
            plan.insert("tokenBudget".into(), command["tokenBudget"].clone());
        }
        let message = command["message"].as_str().unwrap_or(objective);
        plan.insert("kind".into(), json!("objective"));
        plan.insert("objective".into(), json!(objective));
        plan.insert("message".into(), json!(message));
        plan.insert("reportSkip".into(), json!(truthy(&command["message"])));
        return Ok(Value::Object(plan));
    }
    // A budget edit forwards whatever the command named, null included (the bridge checks it).
    if let Some(budget) = command.get("tokenBudget") {
        plan.insert("tokenBudget".into(), budget.clone());
    }
    if plan.is_empty() {
        return Err(Fault::new(
            "invalid_params",
            "set_goal requires an objective, a tokenBudget, a timeLimitMinutes, or an action.",
        ));
    }
    plan.insert("kind".into(), json!("limits"));
    Ok(Value::Object(plan))
}

/// Stock's goal result (`RpcGoalResult`) as the GUI's flat `RpcGoalState`, and whether the bridge's Momo time limit is
/// read for it (a goal that is still going: not complete or dropped).
fn goal_state(result: &Value) -> Value {
    let state = &result["state"];
    let goal = &state["goal"];
    if !truthy(goal) {
        return json!({ "state": { "enabled": false }, "timed": false });
    }
    let mut flat = Map::new();
    flat.insert("enabled".into(), state["enabled"].clone());
    for (key, value) in [
        ("status", &goal["status"]),
        ("objective", &goal["objective"]),
        ("tokenBudget", &goal["tokenBudget"]),
        ("tokensUsed", &goal["tokensUsed"]),
        ("timeUsedSeconds", &goal["timeUsedSeconds"]),
        ("mode", &state["mode"]),
    ] {
        let present = match key {
            "mode" => state.get("mode").is_some(),
            _ => goal.get(key).is_some(),
        };
        if present {
            flat.insert(key.into(), value.clone());
        }
    }
    let timed =
        truthy(&goal["status"]) && goal["status"] != "complete" && goal["status"] != "dropped";
    json!({ "state": flat, "timed": timed })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_slot_grant_and_revoke_pass_main_s_desktop_slot_door() {
        for method in DESKTOP_SLOT_METHODS {
            assert_eq!(desktop_slot_method(Some(&json!(method))).unwrap(), method);
        }
        for (method, shown) in [
            (Some(json!("modes.unknown")), "modes.unknown"),
            (Some(json!("desktop_slot.grant ")), "desktop_slot.grant "),
            (Some(json!(7)), "7"),
            (Some(Value::Null), "null"),
            (None, "undefined"),
        ] {
            let fault = desktop_slot_method(method.as_ref()).unwrap_err();
            assert_eq!(fault.code, "invalid_method");
            assert_eq!(
                fault.message,
                format!("{shown} is not a desktop slot method.")
            );
        }
    }

    fn slash_of(line: &str) -> Result<String, Fault> {
        slash(&SlashParams {
            line: line.into(),
            commands: json!([
                { "name": "fresh", "source": "builtin" },
                { "name": "add-dir", "aliases": ["dir"], "source": "builtin" },
                { "name": "review", "source": "extension" },
                { "name": "nameless" },
            ]),
            version: "18.8.0".into(),
        })
    }

    #[test]
    fn a_builtin_or_its_alias_is_sent_trimmed() {
        assert_eq!(slash_of("  /fresh \n").unwrap(), "/fresh");
        assert_eq!(slash_of("/add-dir /tmp").unwrap(), "/add-dir /tmp");
        assert_eq!(slash_of("/dir:/tmp").unwrap(), "/dir:/tmp");
    }

    #[test]
    fn reload_plugins_uses_reload_keep_only_when_the_old_builtin_is_missing() {
        let mut request = SlashParams {
            line: "/reload-plugins".into(),
            commands: json!([{ "name": "reload", "aliases": ["refresh"], "source": "builtin" }]),
            version: "19.8.11".into(),
        };
        assert_eq!(slash(&request).unwrap(), "/reload keep");
        for line in ["/reload-plugins extra", "/reload-plugins:tree"] {
            request.line = line.into();
            assert_eq!(slash(&request).unwrap_err().code, "unsupported");
        }
        request.line = "/reload-plugins".into();
        request.commands[0]["source"] = json!("extension");
        assert_eq!(slash(&request).unwrap_err().code, "unsupported");

        request.commands = json!([{ "name": "reload-plugins", "source": "builtin" }]);
        assert_eq!(slash(&request).unwrap(), "/reload-plugins");
        request.commands = json!([
            { "name": "reload-plugins", "source": "builtin" },
            { "name": "reload", "source": "builtin" },
        ]);
        assert_eq!(slash(&request).unwrap(), "/reload-plugins");
    }

    #[test]
    fn any_other_name_is_refused_before_it_could_reach_the_model() {
        for line in ["/review", "/nameless", "/move there"] {
            let fault = slash_of(line).unwrap_err();
            assert_eq!(fault.code, "unsupported", "{line}");
        }
        assert_eq!(
            slash_of("/move x").unwrap_err().message,
            "omp 18.8.0 has no /move command"
        );
        let fault = slash(&SlashParams {
            line: "/fresh".into(),
            commands: Value::Null,
            version: "1".into(),
        })
        .unwrap_err();
        assert_eq!(fault.code, "unsupported");
    }

    #[test]
    fn text_that_is_no_slash_command_is_an_error() {
        for line in ["fresh", "/", "/ fresh", "/:x"] {
            let fault = slash_of(line).unwrap_err();
            assert_eq!(fault.code, "invalid_params", "{line}");
            assert_eq!(fault.message, format!("Not a slash command: {line}"));
        }
    }

    #[test]
    fn a_conditional_prompt_is_a_steer_only_when_it_joins_a_running_turn() {
        let note = |command: Value, running| typed_note(&command, running);
        assert_eq!(
            note(
                json!({"type":"prompt","message":"start","streamingBehavior":"steer"}),
                false
            ),
            json!({"text":"start","steer":false})
        );
        assert_eq!(
            note(json!({"type":"steer","message":"how far?"}), true),
            json!({"text":"how far?","steer":true})
        );
        assert_eq!(
            note(
                json!({"type":"prompt","message":"join","streamingBehavior":"steer"}),
                true
            ),
            json!({"text":"join","steer":true})
        );
        assert_eq!(
            note(
                json!({"type":"prompt","message":"later","streamingBehavior":"followUp"}),
                true
            ),
            json!({"text":"later","steer":false})
        );
        assert_eq!(
            note(json!({"type":"follow_up","message":"after"}), true),
            json!({"text":"after","steer":false})
        );
    }

    #[test]
    fn an_agents_message_a_retry_or_a_command_without_text_is_no_persons_prompt() {
        let wrapped = "<momo-agent-message from=\"worker\">\nstatus?\n</momo-agent-message>";
        for command in [
            json!({"type":"steer","message":wrapped}),
            json!({"type":"abort_and_prompt","message":"again"}),
            json!({"type":"get_state"}),
            json!({"type":"prompt","message":7}),
        ] {
            assert_eq!(typed_note(&command, true), Value::Null, "{command}");
        }
    }

    #[test]
    fn a_goal_action_wins_over_every_field() {
        assert_eq!(
            goal_plan(&json!({"action":"resume","objective":"x"})).unwrap(),
            json!({"kind":"action","action":"resume"})
        );
    }

    #[test]
    fn an_objective_keeps_a_numeric_budget_its_limit_and_its_first_message() {
        assert_eq!(
            goal_plan(&json!({"objective":"  ship it ","tokenBudget":5000,"timeLimitMinutes":30}))
                .unwrap(),
            json!({"kind":"objective","objective":"ship it","message":"ship it","reportSkip":false,"tokenBudget":5000,"timeLimitMinutes":30})
        );
        assert_eq!(
            goal_plan(&json!({"objective":"x","tokenBudget":"lots","timeLimitMinutes":null,"message":"go"})).unwrap(),
            json!({"kind":"objective","objective":"x","message":"go","reportSkip":true,"timeLimitMinutes":null})
        );
        assert_eq!(
            goal_plan(&json!({"objective":"x","timeLimitMinutes":"soon"})).unwrap(),
            json!({"kind":"objective","objective":"x","message":"x","reportSkip":false})
        );
    }

    #[test]
    fn without_an_objective_a_budget_or_limit_is_an_edit_and_nothing_is_an_error() {
        assert_eq!(
            goal_plan(&json!({"objective":"  ","tokenBudget":null})).unwrap(),
            json!({"kind":"limits","tokenBudget":null})
        );
        assert_eq!(
            goal_plan(&json!({"timeLimitMinutes":null})).unwrap(),
            json!({"kind":"limits","timeLimitMinutes":null})
        );
        let fault = goal_plan(&json!({"type":"set_goal","timeLimitMinutes":"x"})).unwrap_err();
        assert_eq!(
            fault.message,
            "set_goal requires an objective, a tokenBudget, a timeLimitMinutes, or an action."
        );
    }

    #[test]
    fn a_stock_goal_shows_flat_and_reads_the_limit_only_while_it_goes_on() {
        assert_eq!(
            goal_state(&json!({"goal":null,"state":null})),
            json!({"state":{"enabled":false},"timed":false})
        );
        assert_eq!(
            goal_state(&json!({"state":{"enabled":true,"goal":null}})),
            json!({"state":{"enabled":false},"timed":false})
        );
        assert_eq!(
            goal_state(&json!({"state":{"enabled":true,"mode":"auto","goal":{
                "status":"active","objective":"x","tokenBudget":null,"tokensUsed":12,"timeUsedSeconds":3
            }}})),
            json!({"state":{"enabled":true,"status":"active","objective":"x","tokenBudget":null,"tokensUsed":12,"timeUsedSeconds":3,"mode":"auto"},"timed":true})
        );
        for status in ["complete", "dropped", ""] {
            let view = goal_state(
                &json!({"state":{"enabled":false,"goal":{"status":status,"objective":"x"}}}),
            );
            assert_eq!(view["timed"], false, "{status}");
        }
    }
}
