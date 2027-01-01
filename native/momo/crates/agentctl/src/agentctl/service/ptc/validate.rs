use super::super::desktop::args::plan_args;
use super::{budget::*, plan::*};
use serde_json::Value;

pub(super) fn name(s: &str) -> bool {
    (1..=48).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
fn index(s: &str) -> bool {
    s.parse::<usize>().is_ok_and(|i| i.to_string() == s)
}

/// Check the producer's public projection, not just the existence of a step.
/// Array lengths and nullable values are checked when the producer finishes.
pub(super) fn path(known: &[Step], raw: &str) -> Checked<usize> {
    let (id, tail) = raw.split_once('/').ok_or("bad_path")?;
    let index_of = known
        .iter()
        .position(|s| s.id == id)
        .ok_or("missing_step")?;
    let step = &known[index_of];
    let parts: Vec<_> = tail.split('/').collect();
    if parts.len() > DEPTH || raw.len() > 256 {
        return Err("bad_path");
    }
    let valid = match (step.tool, parts.as_slice()) {
        (PtcTool::Sessions | PtcTool::Compare, ["sessions" | "ids"]) => true,
        (PtcTool::Sessions | PtcTool::Compare, ["ids", i]) => index(i),
        (PtcTool::Sessions | PtcTool::Compare | PtcTool::SessionOpen, ["sessions", i]) => index(i),
        (PtcTool::Sessions, ["sessions", i, "id" | "status"]) => index(i),
        (PtcTool::Sessions | PtcTool::Compare, ["count"]) => true,
        (
            PtcTool::Compare,
            [
                "sessions",
                i,
                "id" | "checksPassed" | "mergeable" | "mergeReady",
            ],
        ) => index(i),
        (PtcTool::Compare, ["winner" | "mergeReady"]) => true,
        (PtcTool::Merge, ["merged" | "sha" | "session" | "status"]) => true,
        (PtcTool::SessionOpen, ["session" | "queued" | "sessions" | "tabId" | "status"]) => true,
        (PtcTool::SessionOpen, ["sessions", i, "id" | "queued" | "started"]) => index(i),
        (PtcTool::SessionStop, ["session" | "stopped" | "closed" | "deleted" | "status"]) => true,
        (PtcTool::Find, ["skill" | "tool" | "mcp"]) => true,
        (
            PtcTool::Find,
            ["skill", i, "scope" | "version" | "pack" | "hidden"] | ["mcp", i, "server"],
        ) => index(i),
        (
            PtcTool::Find,
            ["skill" | "tool" | "mcp", i]
            | [
                "skill" | "tool" | "mcp",
                i,
                "name" | "kind" | "when" | "call_hint" | "status" | "read_only",
            ],
        ) => index(i),
        (
            PtcTool::Skill,
            [
                "skills" | "content" | "name" | "scope" | "pack" | "hidden" | "version" | "uses"
                | "success_rate" | "trigger",
            ],
        ) => true,
        (
            PtcTool::Skill,
            ["skills", i]
            | [
                "skills",
                i,
                "name" | "scope" | "pack" | "hidden" | "version" | "description" | "when"
                | "call_hint",
            ],
        ) => index(i),
        (PtcTool::Recall, ["hits" | "notes"]) => true,
        (PtcTool::Recall, ["hits", i, "ref"]) => step.uses_home() && index(i),
        (PtcTool::HomeSearch, ["hits" | "hasHits"]) => true,
        (PtcTool::HomeSearch, ["hits", i, "reason", j]) => index(i) && index(j),
        (
            PtcTool::HomeSearch,
            ["hits", i]
            | [
                "hits",
                i,
                "ref" | "title" | "excerpt" | "heading" | "reason" | "needsRevalidation",
            ],
        ) => index(i),
        (
            PtcTool::HomeSearch,
            ["insights"]
            | [
                "insights",
                "gaps" | "evaluated" | "top3Hits" | "leaks" | "repeatFailureRate" | "firstPassRate",
            ],
        ) => step.args["insights"] == true,
        (
            PtcTool::HomeSearch,
            ["insights", "gaps", i]
            | [
                "insights",
                "gaps",
                i,
                "topic" | "misses" | "repeats" | "corrections" | "resolved",
            ],
        ) => step.args["insights"] == true && index(i),
        (PtcTool::HomeRead, ["ref" | "heading" | "text"]) => true,
        (PtcTool::HomeLinks, ["ref" | "links" | "backlinks"]) => true,
        (
            PtcTool::HomeLinks,
            ["links" | "backlinks", i] | ["links" | "backlinks", i, "ref" | "title"],
        ) => index(i),
        (
            PtcTool::Recall,
            ["hits", i]
            | [
                "hits",
                i,
                "source" | "session" | "title" | "excerpt" | "folder" | "path",
            ],
        ) => index(i),
        (PtcTool::Memory, ["text"]) => true,
        (PtcTool::Mcp, ["output"]) => true,
        (PtcTool::Item, p)
            if matches!(step.args["action"].as_str(), Some("list" | "show"))
                && (step.args.get("room").is_some() || step.args.get("scope").is_some()) =>
        {
            match p {
                ["scope" | "room" | "room_device" | "items" | "members" | "count"] => true,
                ["members", i]
                | ["members", i, "bot" | "name" | "device" | "availability"]
                | ["items", i]
                | [
                    "items",
                    i,
                    "id" | "bot" | "title" | "number" | "version" | "status" | "done_means"
                    | "wait" | "until" | "ask" | "after" | "description",
                ] => index(i),
                _ => false,
            }
        }
        (PtcTool::Item, p) => match step.args["action"].as_str() {
            Some("list") => match p {
                ["items" | "count"] => true,
                ["items", i]
                | [
                    "items",
                    i,
                    "id" | "status" | "number" | "version" | "worker",
                ] => index(i),
                _ => false,
            },
            Some("claim") => matches!(p, ["id" | "generation"]),
            _ => matches!(p, ["id" | "status" | "number" | "version" | "worker"]),
        },
        _ => false,
    };
    if valid { Ok(index_of) } else { Err("bad_path") }
}
// Even the status of a search hit depends on untrusted tool descriptions.
// Only allow a literal readiness test on the same named server. Evaluation
// also checks that the actual first row belongs to that server.
pub(super) fn guarded_server(known: &[Step], step: &Step) -> bool {
    let Some(Condition::Equals { at, eq }) = &step.when else {
        return false;
    };
    let Some((id, "mcp/0/status")) = at.split_once('/') else {
        return false;
    };
    step.tool == PtcTool::Mcp
        && matches!(eq.as_str(), Some("ready" | "deferred"))
        && known.iter().any(|s| {
            s.id == id
                && s.tool == PtcTool::Find
                && s.args["query"] == step.args["server"]
                && s.args["kinds"]
                    .as_array()
                    .is_none_or(|kinds| kinds.iter().any(|k| k == "mcp"))
        })
}

fn dependency(known: &[Step], raw: &str) -> Checked<usize> {
    let index = path(known, raw)?;
    // Home content is selectable evidence only. Only opaque references can
    // flow to the arguments of another Home read.
    if known[index].uses_home() && !raw.ends_with("/ref") {
        return Err("taint");
    }
    if known[index].tool == PtcTool::Find
        && let Some((_, tail)) = raw.split_once('/')
        && tail.split('/').next() == Some("mcp")
    {
        return Err("taint");
    }
    Ok(index)
}

fn expression(
    known: &[Step],
    v: &Value,
    depth: usize,
    dependencies: &mut Vec<usize>,
) -> Checked<()> {
    if depth > DEPTH {
        return Err("max_depth");
    }
    match v {
        Value::Object(m) if m.contains_key("$from") => {
            if m.len() != 1 || depth == 0 {
                return Err("bad_reference");
            }
            dependencies.push(dependency(
                known,
                m["$from"].as_str().ok_or("bad_reference")?,
            )?);
        }
        Value::Object(m) => {
            for v in m.values() {
                expression(known, v, depth + 1, dependencies)?
            }
        }
        Value::Array(a) => {
            for v in a {
                expression(known, v, depth + 1, dependencies)?
            }
        }
        _ => {}
    }
    Ok(())
}

// The operation and the server are authority, never expressions. The annotation
// comes from discovery, not from the plan. Recheck after resolving references.
pub(super) fn arguments(tool: PtcTool, args: &mut Value, deferred: bool) -> Checked<()> {
    match tool {
        PtcTool::Forbidden => return Err("not_in_plan"),
        PtcTool::Skill
            if !matches!(
                args["action"].as_str(),
                Some("list" | "view" | "match" | "record_outcome")
            ) =>
        {
            return Err("not_in_plan");
        }
        PtcTool::Skill if args.get("scope").is_some_and(|v| !v.is_string()) => {
            return Err("invalid_args");
        }
        PtcTool::Memory if args["action"] != "read" => return Err("not_in_plan"),
        PtcTool::Recall if args.get("include_home").is_some_and(|v| !v.is_boolean()) => {
            return Err("invalid_args");
        }
        PtcTool::Item if !args["action"].is_string() => return Err("invalid_args"),
        PtcTool::Mcp => {
            if !["server", "tool"]
                .iter()
                .all(|&key| args[key].as_str().is_some_and(|v| !v.trim().is_empty()))
                || !args.as_object().is_some_and(|m| {
                    m.keys()
                        .all(|k| matches!(k.as_str(), "server" | "tool" | "arguments"))
                })
                || args.get("arguments").is_some_and(|a| !a.is_object())
            {
                return Err("not_in_plan");
            }
            return Ok(());
        }
        _ => {}
    }
    if !args.is_object() || !plan_args(tool.name(), args, deferred) {
        return Err("invalid_args");
    }
    Ok(())
}

pub(in crate::agentctl::service) fn check(raw: &Value) -> Checked<()> {
    parse(raw).map(drop)
}

pub(in crate::agentctl::service) fn writes(raw: &Value) -> bool {
    parse(raw).is_ok_and(|p| p.writes())
}

pub(super) fn parse(raw: &Value) -> Checked<Plan> {
    if size(raw) > INPUT {
        return Err("max_input");
    }
    // Option<T> would otherwise silently accept null for every optional field.
    let null = |v: &Value, k: &str| v.get(k).is_some_and(Value::is_null);
    if null(raw, "kernel")
        || (raw.get("kernel").is_none() && raw.get("steps").is_none())
        || null(raw, "select")
        || null(raw, "request_id")
        || null(raw, "timeout_ms")
        || raw["steps"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| null(s, "group") || null(s, "when")))
    {
        return Err("invalid_plan");
    }
    let mut plan: Plan = serde_json::from_value(raw.clone()).map_err(|_| "invalid_plan")?;
    if (plan.steps.is_empty() && raw.get("steps").is_some()) || plan.steps.len() > STEPS {
        return Err("max_steps");
    }
    if plan.select.as_ref().is_some_and(|v| v.len() > STEPS) {
        return Err("max_select");
    }
    if plan
        .timeout_ms
        .is_some_and(|ms| !(1..=MAX_MS).contains(&ms))
    {
        return Err("invalid_timeout");
    }
    if plan
        .request_id
        .as_ref()
        .is_some_and(|id| id.trim().is_empty() || id.len() > 128)
    {
        return Err("invalid_request_id");
    }
    let mut writes = 0;
    for i in 0..plan.steps.len() {
        let (known, rest) = plan.steps.split_at_mut(i);
        let step = &mut rest[0];
        let mut dependencies = Vec::new();
        if !name(&step.id) || step.group.as_deref().is_some_and(|s| !name(s)) {
            return Err("invalid_id");
        }
        if known.iter().any(|s| s.id == step.id) {
            return Err("duplicate_id");
        }
        expression(known, &step.args, 0, &mut dependencies)?;
        let follows_ref = matches!(step.tool, PtcTool::HomeRead | PtcTool::HomeLinks);
        if follows_ref && dependencies.iter().any(|&index| !known[index].uses_home()) {
            return Err("taint");
        }
        // The host's batch open is internally concurrent. Keep the single-write
        // boundary, including after references resolve.
        if step.tool == PtcTool::SessionOpen
            && step
                .args
                .get("sessions")
                .is_some_and(|v| v.as_array().is_none_or(|a| a.len() != 1))
        {
            return Err("single_open_required");
        }
        if let Some(condition) = &step.when {
            let (at, value) = match condition {
                Condition::Equals { at, eq } => (at, eq),
                Condition::Member { path, value } => (path, value),
            };
            // A boolean presence check can skip an empty lookup. Home
            // text and titles may never control a conditional operation.
            let guard_hit = follows_ref
                && matches!(condition, Condition::Equals { eq, .. } if eq.is_boolean())
                && at.ends_with("/hasHits");
            dependencies.push(if guard_hit || guarded_server(known, step) {
                path(known, at)?
            } else {
                dependency(known, at)?
            });
            expression(known, value, 1, &mut dependencies)?;
        }
        for index in dependencies {
            // Include conditions as well as nested arguments. No intermediate
            // Momo read can launder external data into a later write.
            let source = &known[index];
            if source.uses_home() && !follows_ref {
                return Err("taint");
            }
            if source.tool == PtcTool::Mcp
                && (step.tool != PtcTool::Mcp || source.args["server"] != step.args["server"])
            {
                return Err("taint");
            }
            step.after = step.after.max(index + 1);
            step.depth = step.depth.max(known[index].depth + 1);
        }
        arguments(step.tool, &mut step.args.clone(), true)?;
        if step.depth > DEPTH {
            return Err("max_depth");
        }
        if step.effect() == Effect::Write {
            writes += 1
        }
    }
    if writes > WRITES {
        return Err("max_writes");
    }
    // Check the whole plan before any operation. Even an independent write
    // or server lookup could disclose a conditional Home result.
    if plan.uses_home()
        && plan
            .steps
            .iter()
            .any(|s| s.effect() != Effect::Read || s.uses_mcp())
    {
        return Err("taint");
    }
    if let Some(program) = &plan.kernel {
        // Never journal cell data or carry grants from private/MCP reads
        // forward. Sessions have recheckable visibility on every invocation.
        if plan.request_id.is_some() || plan.steps.iter().any(|s| s.tool != PtcTool::Sessions) {
            return Err("kernel_scope");
        }
        program.validate(&plan.steps)?;
    }
    for key in plan.select.iter().flatten() {
        if plan.kernel.is_some()
            && let Some(var) = key.strip_prefix('$')
        {
            super::program::identifier(var)?;
            continue;
        }
        path(&plan.steps, key)?;
    }
    Ok(plan)
}
