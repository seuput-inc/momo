//! The strict JSON Schema subset emitted by tools.test.ts from the host's Zod schemas.
//! Loosen only fields the published tool schema permits, then run the strict checks.
use super::TOOLS;
use serde_json::{Value, json};

pub(in crate::agentctl::service) const ITEM_REOPEN: &str = "Cannot combine item and reopen. If the item has a worker, use momo_session_send with item, message and request_id. If the assignment was released, start a new worker with momo_session_open using item, the same folder and worktree:false.";

fn branch<'a>(s: &'a Value, kind: &str) -> Option<&'a Value> {
    std::iter::once(s)
        .chain(s["anyOf"].as_array().into_iter().flatten())
        .find(|c| c["type"] == kind)
}
fn loose(s: &Value, v: &mut Value) {
    if let Some(raw) = v.as_str() {
        let takes = |k| branch(s, k).is_some();
        if takes("string") || (s.get("type").is_none() && s.get("anyOf").is_none()) {
            return;
        }
        let text = raw.trim();
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let number = text.strip_prefix('-').unwrap_or(text);
        let decimal = number
            .split_once('.')
            .map_or_else(|| digits(number), |(a, b)| digits(a) && digits(b));
        if (takes("number") || takes("integer")) && decimal {
            if let Ok(n) = text.parse::<f64>()
                && n.is_finite()
            {
                *v = json!(n);
            }
        } else if ((takes("object") && text.starts_with('{'))
            || (takes("array") && text.starts_with('['))
            || (takes("boolean") && matches!(text, "true" | "false")))
            && let Ok(parsed) = serde_json::from_str(text)
        {
            *v = parsed;
        }
    }
    if let Some(list) = v.as_array_mut()
        && let Some(schema) = branch(s, "array")
    {
        for item in list {
            loose(&schema["items"], item);
        }
    } else if let Some(map) = v.as_object_mut()
        && let Some(schema) = branch(s, "object")
    {
        for (k, v) in map {
            loose(&schema["properties"][k.as_str()], v);
        }
    }
}

fn matches_pattern(key: &str, v: &str) -> bool {
    let clean = |s: &str| !s.is_empty() && !s.chars().any(char::is_whitespace);
    match key {
        "ref" | "suggested_links" => {
            v.len() == 32 && v.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        "since" => {
            (2..=10).contains(&v.len())
                && matches!(v.as_bytes().last(), Some(b's' | b'm' | b'h' | b'd' | b'w'))
                && v.as_bytes()[..v.len() - 1].iter().all(u8::is_ascii_digit)
        }
        "daily_at" => matches!(
            v.as_bytes(),
            [b'0' | b'1', b'0'..=b'9', b':', b'0'..=b'5', b'0'..=b'9']
                | [b'2', b'0'..=b'3', b':', b'0'..=b'5', b'0'..=b'9']
        ),
        "repo" => v.split_once('/').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                && b.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        }),
        "url" => v.strip_prefix("https://").is_some_and(clean),
        "target" => {
            v == "self"
                || v.strip_prefix("bot:").is_some_and(|s| {
                    s.chars().next().is_some_and(|c| !c.is_whitespace())
                        && !s.contains(['\n', '\r'])
                        && s.encode_utf16().count() <= 200
                })
        }
        "remote" => clean(v) && !v.starts_with('-') && v.encode_utf16().count() <= 100,
        "topic" => {
            !v.is_empty()
                && v.len() <= 64
                && !matches!(v, "archive" | "journal" | "history")
                && v.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
        "until" | "snooze_until" => iso(v),
        _ => false,
    }
}

fn iso(v: &str) -> bool {
    let date = v.as_bytes();
    date.len() >= 10
        && date[4] == b'-'
        && date[7] == b'-'
        && date[..4].iter().all(u8::is_ascii_digit)
        && (date.len() == 10 || date[10] == b'T')
        && crate::clock::parse_iso(v).is_some_and(f64::is_finite)
}

fn check(key: &str, s: &Value, v: &mut Value) -> bool {
    check_value(key, s, v, false)
}

// A plan may defer a field until its producer finishes. Its full value must pass
// the same strict schema again after evaluation, before the host sees the call.
pub(in crate::agentctl::service) fn plan_args(
    name: &str,
    args: &mut Value,
    deferred: bool,
) -> bool {
    check_value("", &TOOLS["arguments"][name], args, deferred) && refined(name, args)
}

fn check_value(key: &str, s: &Value, v: &mut Value, deferred: bool) -> bool {
    if deferred && !key.is_empty() && v.get("$from").is_some() {
        return true;
    }
    if let Some(options) = s["anyOf"].as_array().or_else(|| s["oneOf"].as_array()) {
        for o in options {
            let mut arg = v.clone();
            if check_value(key, o, &mut arg, deferred) {
                *v = arg;
                return true;
            }
        }
        return false;
    }
    if s.get("const").is_some_and(|wanted| wanted != v)
        || s["enum"]
            .as_array()
            .is_some_and(|choices| !choices.contains(v))
    {
        return false;
    }
    let fits = |n: usize, low: &str, high: &str| {
        s[low].as_u64().is_none_or(|a| a <= n as u64)
            && s[high].as_u64().is_none_or(|b| n as u64 <= b)
    };
    match s["type"].as_str() {
        Some("object") => {
            let Some(map) = v.as_object_mut() else {
                return false;
            };
            if s["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|k| !map.contains_key(k))
            {
                return false;
            }
            for (k, x) in map {
                let Some(field) = s["properties"].get(k).or_else(|| {
                    s.get("additionalProperties")
                        .filter(|schema| schema.is_object())
                }) else {
                    if s["additionalProperties"] == false {
                        return false;
                    }
                    continue;
                };
                if !check_value(k, field, x, deferred) {
                    return false;
                }
            }
            true
        }
        Some("array") => v.as_array_mut().is_some_and(|a| {
            fits(a.len(), "minItems", "maxItems")
                && a.iter_mut()
                    .all(|x| check_value(key, &s["items"], x, deferred))
        }),
        Some("boolean") => v.is_boolean(),
        Some("null") => v.is_null(),
        Some("string") => {
            let Value::String(text) = v else { return false };
            if s["x-trim"] == true {
                *text = text.trim().to_owned();
            }
            // Group names follow the native room editor's Unicode character limit.
            let length = if s["x-bytes"] == true {
                text.len()
            } else if s["x-chars"] == true {
                text.chars().count()
            } else {
                text.encode_utf16().count()
            };
            fits(length, "minLength", "maxLength")
                && (s.get("pattern").is_none() || matches_pattern(key, text))
        }
        Some(t @ ("integer" | "number")) => {
            let Some(n) = v.as_f64() else { return false };
            if (t == "integer" && n.fract() != 0.0)
                || s["minimum"].as_f64().is_some_and(|a| n < a)
                || s["exclusiveMinimum"].as_f64().is_some_and(|a| n <= a)
                || s["maximum"].as_f64().is_some_and(|b| n > b)
            {
                return false;
            }
            if t == "integer" {
                *v = json!(n as i64);
            }
            true
        }
        _ => s.as_object().is_some_and(|o| o.is_empty()),
    }
}

fn refined(tool: &str, v: &Value) -> bool {
    if v["attachments"].as_array().is_some_and(|a| {
        a.iter()
            .any(|x| x.get("path").is_some() == x.get("image").is_some())
    }) {
        return false;
    }
    let has = |k: &str| v.get(k).is_some();
    match tool {
        "momo_home_search" => {
            v["query"]
                .as_str()
                .is_none_or(|query| !query.contains('\0'))
                && (has("query") || v["insights"] == true)
        }
        "momo_home_propose" => v["applies_to"].as_array().is_none_or(|tags| {
            tags.iter().all(|tag| {
                tag.as_str().is_some_and(|s| {
                    s.get(..8)
                        .is_none_or(|p| !p.eq_ignore_ascii_case("project/"))
                })
            })
        }),
        "momo_room" => match v["action"].as_str() {
            Some("preview") => {
                has("room")
                    && has("target")
                    && v.as_object().is_some_and(|o| {
                        o.keys().all(|key| {
                            matches!(
                                key.as_str(),
                                "action" | "room" | "target" | "leader" | "projects" | "moveBots"
                            )
                        })
                    })
            }
            Some("apply") => {
                has("room") && has("token") && v.as_object().is_some_and(|o| o.len() == 3)
            }
            _ if has("target") || has("token") || has("projects") || has("moveBots") => false,
            Some("create") => {
                has("name")
                    && ![
                        "room",
                        "bot",
                        "text",
                        "limit",
                        "attachments",
                        "request_id",
                        "images",
                        "uiMessages",
                    ]
                    .iter()
                    .any(|k| has(k))
            }
            Some("invite") => {
                has("room") && has("bot") && v.as_object().is_some_and(|o| o.len() == 3)
            }
            action => {
                let post = action == Some("post");
                !has("name")
                    && !has("members")
                    && !has("leader")
                    && !has("bot")
                    && (post
                        || !has("attachments")
                            && !has("request_id")
                            && !has("images")
                            && !has("uiMessages"))
                    && (!has("attachments")
                        || v["text"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty()))
            }
        },
        "momo_session_open" => {
            if let Some(batch) = v["sessions"].as_array() {
                v.as_object()
                    .is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "sessions" | "show")))
                    && batch.iter().all(|t| refined(tool, t))
            } else {
                (v["mode"] != "goal" || has("message"))
                    && if has("reopen") {
                        !has("worktree") && !has("mode") && !has("throwaway")
                    } else {
                        !has("restore")
                    }
            }
        }
        "momo_session_send" => {
            ["session", "sessions", "item"]
                .into_iter()
                .filter(|k| has(k))
                .count()
                == 1
                && (!has("item") || (has("request_id") && !has("attachments")))
        }
        "momo_skill" => match v["action"].as_str() {
            Some("list" | "catalog") => true,
            Some("match") => {
                has("query")
                    && v.as_object().is_some_and(|m| {
                        m.keys()
                            .all(|k| matches!(k.as_str(), "action" | "scope" | "query"))
                    })
            }
            Some("scan") => has("source"),
            Some("install") => has("source") && has("digest"),
            Some("view" | "delete") => has("name"),
            Some("create") => has("name") && has("description") && has("body"),
            Some("patch") => has("name") && has("reason") && has("workaround"),
            Some("record_outcome") => {
                has("name") && (v["success"] == true || (v["success"] == false && has("reason")))
            }
            _ => false,
        },
        "momo_session_result" => has("session") != has("sessions"),
        "momo_session_read" => !has("before") || !has("after"),
        "momo_schedule" => ["at", "by"].iter().all(|&k| v[k].as_str().is_none_or(iso)),
        _ => true,
    }
}
pub(in crate::agentctl::service) fn parse(request: &Value) -> Value {
    let name = request["tool"].as_str().unwrap_or_default();
    if name == "momo_ptc" {
        return match super::super::ptc::validate::check(&request["args"]) {
            Ok(_) => json!({"ok":true,"args":request["args"]}),
            Err(code) => json!({"ok":false,"error":code}),
        };
    }
    let schema = &TOOLS["arguments"][name];
    let mut args = request["args"].clone();
    if request["loose"] == true {
        if args.is_null() {
            args = json!({});
        }
        if let Some(def) = TOOLS["hostTools"]
            .as_array()
            .and_then(|a| a.iter().find(|t| t["name"] == name))
        {
            loose(&def["parameters"], &mut args);
        }
        // Some MCP clients fill unused optional inputs with null. For add, an omitted
        // value means the board default. Keep unknown fields and the required action
        // for strict validation, and never rewrite the owner's acceptance text.
        if name == "momo_item"
            && args["action"] == "add"
            && let Some(fields) = args.as_object_mut()
        {
            fields.retain(|key, value| !value.is_null() || schema["properties"].get(key).is_none());
            if let Some(Value::String(status)) = fields.get_mut("status") {
                *status = status.trim().to_owned();
            }
        }
    }
    if name == "momo_session_open" {
        let conflict = |one: &Value| one.get("item").is_some() && one.get("reopen").is_some();
        if conflict(&args) {
            return json!({"ok":false,"error":ITEM_REOPEN});
        }
        if let Some(index) = args["sessions"]
            .as_array()
            .and_then(|items| items.iter().position(conflict))
        {
            return json!({"ok":false,"error":format!("sessions[{index}] {ITEM_REOPEN}")});
        }
    }
    if check("", schema, &mut args) && refined(name, &args) {
        json!({"ok":true,"args":args})
    } else if name == "momo_session_open"
        && (args["mode"] == "plan"
            || args["sessions"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item["mode"] == "plan")))
    {
        json!({"ok":false,"error":r#"Plan mode was removed from Momo. Use mode "goal" with a message or no mode for a plain first message."#})
    } else if name == "momo_item" {
        // The caller supplies the tool name. Report the offending key without echoing its contents.
        if let Some(fields) = args.as_object_mut() {
            for (key, value) in fields {
                let Some(field) = schema["properties"].get(key) else {
                    return json!({"ok":false, "error":format!("Unknown argument {key}")});
                };
                if !check(key, field, value) {
                    let expected = field.get("enum").map_or_else(
                        || field["type"].as_str().unwrap_or("a valid value").to_owned(),
                        |values| format!("one of {values}"),
                    );
                    return json!({"ok":false, "error":format!("{key} must be {expected}")});
                }
            }
        }
        json!({"ok":false,"error":"Expected an object with an action"})
    } else {
        json!({"ok":false,"error":format!("Invalid arguments for {name}")})
    }
}

#[test]
fn home_tools_require_current_refs_and_structured_bounded_proposals() {
    use crate::agentctl::service::{text::mutates, types::Tool};
    let ticket = "0123456789abcdef".repeat(2);
    for loose in [false, true] {
        let valid = |tool: Tool, args: Value| {
            parse(&json!({"tool":tool.name(),"args":args,"loose":loose}))["ok"] == true
        };
        assert!(valid(
            Tool::Recall,
            json!({"query":"memo","include_home":true})
        ));
        assert!(valid(Tool::HomeSearch, json!({"query":"memo","limit":5})));
        assert!(valid(Tool::HomeSearch, json!({"insights":true})));
        for args in [
            json!({}),
            json!({"query":" "}),
            json!({"insights":false}),
            json!({"query":"memo","limit":6}),
            json!({"query":"memo","project":"another"}),
        ] {
            assert!(!valid(Tool::HomeSearch, args));
        }
        for tool in [Tool::HomeRead, Tool::HomeLinks] {
            assert!(valid(tool, json!({"ref":ticket})));
            for wrong in [
                "lessons/file.md",
                "../index.md",
                &ticket.to_uppercase(),
                &ticket[1..],
            ] {
                assert!(!valid(tool, json!({"ref":wrong})));
            }
            assert!(!valid(tool, json!({"ref":ticket,"path":"index.md"})));
            assert!(!mutates(tool, &Value::Null));
        }
        let args = json!({"kind":"lesson","title":"A","problem":"B","resolution":"C",
            "applies_to":["file:src/lib.rs","symbol:target"],"evidence":["test passed"],"suggested_links":[ticket]});
        assert!(valid(Tool::HomePropose, args.clone()));
        assert!(mutates(Tool::HomePropose, &args));
        for (key, value) in [
            ("path", json!(".gitignore")),
            ("git", json!("push")),
            ("verified", json!(true)),
            ("kind", json!("shell")),
            ("title", json!("가".repeat(171))),
            ("problem", json!(" ".repeat(3))),
            ("resolution", json!("x".repeat(4097))),
            ("evidence", json!([])),
            ("evidence", json!(["한".repeat(107)])),
            ("evidence", json!(vec!["x"; 9])),
            ("applies_to", json!(["project/foreign"])),
            ("applies_to", json!(["Project/foreign"])),
            ("applies_to", json!(vec!["x"; 17])),
            ("suggested_links", json!(["decisions/foreign.md"])),
            ("suggested_links", json!(vec![&ticket; 9])),
        ] {
            let mut altered = args.clone();
            altered[key] = value;
            assert!(!valid(Tool::HomePropose, altered), "{key}");
        }
    }
}

#[test]
fn direct_visuals_use_the_same_post_schema_from_home_and_a_room_chat() {
    let card = json!({"version":"1.0","createSurface":{"surfaceId":"one",
        "components":[{"id":"root","component":"Text","text":"Check"}]}});
    let args = json!({"action":"post","room":"Crew","uiMessages":[card],"images":["sample.png"]});
    for loose in [true, false] {
        let room = |args: Value| parse(&json!({"tool":"momo_room","args":args,"loose":loose}));
        assert_eq!(room(args.clone())["args"], args);
        for invalid in [
            json!({"action":"create","name":"Crew","images":["p.png"]}),
            json!({"action":"read","room":"Crew","uiMessages":[card]}),
            json!({"action":"post","room":"Crew","uiMessages":[false]}),
            json!({"action":"post","room":"Crew","images":[" "]}),
            json!({"action":"post","room":"Crew","images":vec!["a";25]}),
        ] {
            assert_eq!(room(invalid.clone())["ok"], false, "{invalid}");
        }
    }
}

#[test]
fn room_membership_has_one_schema_for_strict_and_loose_arguments() {
    use crate::agentctl::service::{text::mutates, types::Tool};
    let room =
        |args: Value, loose: bool| parse(&json!({"tool":"momo_room","args":args,"loose":loose}));
    let name = "🍑".repeat(80);
    let made = room(
        json!({"action":"create","name":format!(" {name} "),"members":r#"[" Ada ","Sol@Desk"]"#,"leader":" Sol@Desk "}),
        true,
    );
    assert_eq!(
        made,
        json!({"ok":true,"args":{"action":"create","name":name,"members":["Ada","Sol@Desk"],"leader":"Sol@Desk"}})
    );
    let invite = json!({"action":"invite","room":"Crew","bot":"Sol"});
    assert_eq!(room(invite.clone(), false)["args"], invite);
    for args in [
        json!({"action":"create"}),
        json!({"action":"create","name":"  "}),
        json!({"action":"create","name":"🍑".repeat(81)}),
        json!({"action":"create","name":"Crew","members":vec!["A";33]}),
        json!({"action":"create","name":"Crew","members":[" "]}),
        json!({"action":"create","name":"Crew","members":[{"id":"Ada"}]}),
        json!({"action":"create","name":"Crew","room":"Old"}),
        json!({"action":"invite","bot":"Sol"}),
        json!({"action":"invite","room":"Crew"}),
        json!({"action":"invite","room":"Crew","bot":" "}),
        json!({"action":"invite","room":"Crew","bot":"Sol","leader":"Ada"}),
        json!({"action":"invite","room":"Crew","bot":"Sol","reach":["Mini"]}),
        json!({"action":"invite","room":"Crew","members":["Sol"]}),
        json!({"action":"post","room":"Crew","text":"Hi","bot":"Ada"}),
        json!({"action":"delete","room":"Crew"}),
        json!({"action":"kick","room":"Crew","bot":"Ada"}),
        json!({"action":"update","room":"Crew","leader":"Ada"}),
    ] {
        for loose in [true, false] {
            assert_eq!(room(args.clone(), loose)["ok"], false, "{args}");
        }
    }
    for action in ["list", "read", "post", "create", "invite"] {
        assert_eq!(
            mutates(Tool::Room, &json!({"action":action})),
            !matches!(action, "list" | "read")
        );
    }
}

#[test]
fn transfer_apply_accepts_only_the_room_and_the_preview_token() {
    use crate::agentctl::service::{text::mutates, types::Tool};
    let preview = json!({"action":"preview","room":"Crew","target":"desk-id","leader":"ada","moveBots":["ada"],
        "projects":{"/repos/demo":"D:\\demo","/offline":null}});
    let apply = json!({"action":"apply","room":"Crew","token":"preview-token"});
    assert!(!mutates(Tool::Room, &preview));
    assert!(mutates(Tool::Room, &apply));
    for loose in [true, false] {
        let room = |args: Value| parse(&json!({"tool":"momo_room","args":args,"loose":loose}));
        assert_eq!(room(preview.clone())["args"], preview);
        assert_eq!(room(apply.clone())["args"], apply);
        for invalid in [
            json!({"action":"preview","room":"Crew"}),
            json!({"action":"preview","room":"Crew","target":" "}),
            json!({"action":"preview","room":"Crew","target":"desk","moveBots":[]}),
            json!({"action":"preview","room":"Crew","target":"desk","moveBots":[" "]}),
            json!({"action":"preview","room":"Crew","target":"desk","projects":{"/a":false}}),
            json!({"action":"preview","room":"Crew","target":"desk","token":"other"}),
            json!({"action":"apply","room":"Crew"}),
            json!({"action":"apply","room":"Crew","token":" "}),
            json!({"action":"apply","room":"Crew","token":"tok","target":"other"}),
            json!({"action":"apply","room":"Crew","token":"tok","projects":{}}),
            json!({"action":"apply","room":"Crew","token":"tok","moveBots":["ada"]}),
            json!({"action":"apply","room":"Crew","token":"tok","approved":true}),
            json!({"action":"create","name":"Crew","target":"desk"}),
            json!({"action":"read","room":"Crew","projects":{}}),
            json!({"action":"post","room":"Crew","token":"tok"}),
        ] {
            assert_eq!(room(invalid.clone())["ok"], false, "{invalid}");
        }
    }
}

#[test]
fn desktop_item_reopen_explains_both_assignment_states() {
    let bad = json!({"reopen":"old","item":"i1"});
    let batch = json!([{"folder":"/repo"}, bad]);
    for (args, loose) in [
        (bad, false),
        (json!({"sessions":batch}), false),
        (json!({"sessions":batch.to_string()}), true),
    ] {
        let reply = parse(&json!({"tool":"momo_session_open","args":args,"loose":loose}));
        assert_eq!(reply["ok"], false, "{reply}");
        let message = reply["error"].as_str().unwrap();
        assert_eq!(
            message.contains("sessions[1]"),
            args.get("sessions").is_some()
        );
        for hint in [
            "item",
            "reopen",
            "momo_session_send",
            "folder",
            "worktree:false",
        ] {
            assert!(message.contains(hint), "{message}");
        }
    }
    let separate = json!({"sessions":[{"item":"i1","message":"New task"},{"reopen":"old"}]});
    assert_eq!(
        parse(&json!({"tool":"momo_session_open","args":separate}))["ok"],
        true
    );
}

#[test]
fn desktop_plan_open_stays_invalid_and_explains_both_supported_modes() {
    for args in [
        json!({"mode":"plan","message":"try"}),
        json!({"sessions":[{"mode":"plan"}]}),
    ] {
        let reply = parse(&json!({"tool":"momo_session_open","args":args,"loose":true}));
        assert_eq!(reply["ok"], false);
        let message = reply["error"].as_str().unwrap();
        assert!(
            message.contains("Plan mode was removed from Momo"),
            "{message}"
        );
        assert!(message.contains(r#"mode "goal""#) && message.contains("no mode"));
    }
}

#[test]
fn group_board_selectors_are_the_same_in_strict_and_loose_calls() {
    for loose in [true, false] {
        let run = |args: Value| parse(&json!({"tool":"momo_item","args":args,"loose":loose}));
        assert_eq!(run(json!({"action":"list","scope":"group"}))["ok"], true);
        assert_eq!(
            run(json!({"action":"show","room":" Team ","item":"3"}))["args"]["room"],
            "Team"
        );
        for args in [
            json!({"action":"list","scope":"all"}),
            json!({"action":"list","room":" "}),
            json!({"action":"list","scope":"group","bot":"other"}),
            json!({"action":"list","scope":"group","device":"Desk"}),
        ] {
            assert_eq!(run(args)["ok"], false);
        }
    }
}

#[test]
fn desktop_item_add_preserves_done_means_and_every_published_status() {
    use crate::agentctl::service::types::ItemArgs;
    let run = |args: Value| parse(&json!({"tool":"momo_item", "args":args, "loose":true}));
    for status in crate::agentctl::journal::items::STATUSES
        .into_iter()
        .chain(["review", "merge"])
    {
        let reply = run(json!({
            "action":"add", "title":"회귀 수정", "done_means":"테스트 통과\n검토 완료", "status":status,
            "after":null
        }));
        assert_eq!(reply["ok"], true, "{reply}");
        let item: ItemArgs = serde_json::from_value(reply["args"].clone()).unwrap();
        assert_eq!(item.done_means.as_deref(), Some("테스트 통과\n검토 완료"));
        assert_eq!(item.status.as_deref(), Some(status));
    }
    assert_eq!(
        run(json!({"action":"add", "title":"task", "done_means":null, "status":" planned "}))["args"],
        json!({"action":"add", "title":"task", "status":"planned"})
    );
    for (field, value) in [
        ("status", json!("invalid")),
        ("done_means", json!(42)),
        ("unknown", Value::Null),
    ] {
        let reply = run(json!({"action":"add", "title":"task", (field):value}));
        assert_eq!(reply["ok"], false);
        assert!(reply["error"].as_str().unwrap().contains(field), "{reply}");
    }
}

#[test]
fn desktop_checks_strict_arguments_after_coercing_json_fields() {
    let run = |tool: &str, args: Value| parse(&json!({"tool":tool,"args":args,"loose":true}));
    assert_eq!(
        run(
            "momo_session_open",
            json!({"worktree":"{\"base\":\"main\"}"})
        )["args"]["worktree"]["base"],
        "main"
    );
    assert_eq!(
        run("momo_sessions", json!({"limit":"3","query":" hi "}))["args"],
        json!({"limit":3,"query":"hi"})
    );
    for (tool, args) in [
        ("momo_session_stop", json!({"session":"x","force":true})),
        (
            "momo_session_result",
            json!({"session":"x","sessions":["x"]}),
        ),
        ("momo_session_open", json!({"sessions":[{"mode":"goal"}]})),
        (
            "momo_report",
            json!({"text":"hi","kind":"done","attachments":[{"path":"x","image":1}]}),
        ),
        (
            "momo_schedule",
            json!({"action":"create","daily_at":"77:88"}),
        ),
    ] {
        assert_eq!(run(tool, args)["ok"], false, "{tool}");
    }
}

#[test]
fn a_room_post_alone_takes_folders_and_a_request_id() {
    let ok =
        |args: Value| parse(&json!({"tool":"momo_room","args":args,"loose":true}))["ok"] == true;
    let folders = json!([{"path":"docs"}]);
    let post =
        json!({"action":"post","room":"r","text":"look","attachments":folders,"request_id":"p1"});
    assert!(ok(post.clone()));
    for (key, value) in [
        ("action", json!("read")),
        ("text", json!(" ")),
        ("attachments", json!([])),
        ("attachments", json!([{"image":1}])),
        ("attachments", json!([{"path":"docs","image":1}])),
        ("attachments", json!(vec![json!({"path":"docs"}); 21])),
        ("request_id", json!("x".repeat(513))),
    ] {
        let mut wrong = post.clone();
        wrong[key] = value;
        assert!(!ok(wrong), "{key}");
    }
    assert!(!ok(
        json!({"action":"create","name":"n","attachments":folders})
    ));
    assert!(!ok(json!({"action":"create","name":"n","request_id":"p1"})));
}

#[test]
fn skill_schema_reaches_host_tools_and_rejects_arbitrary_paths() {
    use crate::agentctl::service::types::Tool;
    let has_skill = |enabled| {
        super::host_tools(enabled)
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "momo_skill")
    };
    assert!(has_skill(true) && !has_skill(false));
    assert_eq!(Tool::from_name("momo_skill"), Some(Tool::Skill));
    let (host, _) = super::super::split_host_tools(
        serde_json::from_value(TOOLS["hostTools"].clone()).unwrap(),
        Vec::new(),
    );
    let mcp = json!(host.iter().find(|tool| tool.name == "momo_skill").unwrap());
    assert_eq!(
        mcp["inputSchema"]["properties"]["action"],
        TOOLS["arguments"]["momo_skill"]["properties"]["action"]
    );
    assert_eq!(mcp["inputSchema"]["additionalProperties"], false);
    let run = |args: Value| parse(&json!({"tool":"momo_skill","args":args,"loose":true}));
    assert_eq!(
        mcp["inputSchema"]["properties"]["scope"],
        TOOLS["arguments"]["momo_skill"]["properties"]["scope"]
    );
    assert_eq!(
        run(
            json!({"action":"create","scope":"global","name":"check","description":"Check","body":"Verify."})
        )["ok"],
        true
    );
    for args in [
        json!({"action":"catalog","query":"design"}),
        json!({"action":"scan","source":"frontend-design"}),
        json!({"action":"install","source":"frontend-design","digest":"a".repeat(64),"accept_warning":true}),
    ] {
        assert_eq!(run(args.clone())["ok"], true);
        assert_eq!(
            super::super::text::mutates(Tool::Skill, &args),
            args["action"] == "install"
        );
    }
    let reply =
        run(json!({"action":"record_outcome","name":"check","success":"true","tokens_saved":"42"}));
    assert_eq!(reply["args"]["tokens_saved"], 42);
    for args in [
        json!({"action":"install"}),
        json!({"action":"create","name":"check"}),
        json!({"action":"patch","name":"check","reason":"error"}),
        json!({"action":"record_outcome","name":"check","success":false}),
        json!({"action":"list","path":"/"}),
        json!({"action":"view","scope":"user"}),
        json!({"action":"record_outcome","tokens_saved":-1}),
    ] {
        assert_eq!(run(args)["ok"], false);
    }
}

#[test]
fn image_tool_uses_the_control_catalog_and_validates_before_generation() {
    use crate::agentctl::service::{text::mutates, types::Tool};
    let name = "momo_generate_image";
    assert_eq!(Tool::from_name(name), Some(Tool::GenerateImage));
    assert!(mutates(Tool::GenerateImage, &json!({})));
    let offered = |enabled| {
        super::host_tools(enabled)
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == name)
    };
    assert!(offered(true) && !offered(false));
    let run = |args: Value| parse(&json!({"tool":name,"args":args,"loose":true}));
    assert_eq!(
        run(json!({"prompt":"  cat  ","reference_images":["cat.png"],"aspect_ratio":"1:1"}))["args"]
            ["prompt"],
        "cat"
    );
    for input in [
        json!({}),
        json!({"prompt":" "}),
        json!({"prompt":"a","api_key":"bad"}),
        json!({"prompt":"a","reference_images":[1]}),
    ] {
        assert_eq!(run(input)["ok"], false);
    }
}

#[test]
fn sound_uses_the_mutating_catalog_and_rejects_invalid_arguments() {
    use crate::agentctl::service::{text::mutates, types::Tool};
    let name = "momo_generate_sound";
    assert_eq!(Tool::from_name(name), Some(Tool::GenerateSound));
    assert!(mutates(Tool::GenerateSound, &json!({})));
    let run = |args: Value| parse(&json!({"tool":name,"args":args,"loose":true}));
    assert_eq!(
        run(json!({"prompt":" click ", "seconds":0.1, "output_path":" click.wav "}))["args"],
        json!({"prompt":"click", "seconds":0.1, "output_path":"click.wav"})
    );
    for input in [
        json!({}),
        json!({"prompt":" "}),
        json!({"prompt":"a".repeat(4001)}),
        json!({"prompt":"a","seconds":0}),
        json!({"prompt":"a","seconds":180.1}),
        json!({"prompt":"a","transcript":" "}),
        json!({"prompt":"a","account_id":"bad"}),
        json!({"prompt":"a","api_key":"bad"}),
    ] {
        assert_eq!(run(input)["ok"], false);
    }
}

#[test]
fn bot_schema_only_offers_checked_memory_changes_for_maintenance() {
    let published = TOOLS["hostTools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "momo_bot")
        .unwrap();
    let parameters = &published["parameters"]["properties"];
    let strict = &TOOLS["arguments"]["momo_bot"]["properties"];
    assert_eq!(parameters["action"]["enum"], strict["action"]["enum"]);
    let bot = |args: Value| parse(&json!({"tool":"momo_bot","args":args}));
    assert_eq!(bot(json!({"action":"restart_self"}))["ok"], true);
    assert_eq!(
        bot(json!({"action":"memory_tidy","changes":[]}))["ok"],
        true
    );
    for action in ["look_around", "suggest", "suggestions"] {
        assert_eq!(bot(json!({"action":action}))["ok"], false);
    }
    for field in ["on", "every", "weekdays_only", "focus", "suggestions"] {
        assert!(parameters.get(field).is_none() && strict.get(field).is_none());
    }
}
