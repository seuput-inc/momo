//! Values move only from structured projections. No interpolation, evaluation
//! of returned values, or parsing of the human-readable tool transcript.
use super::{budget::*, plan::*, result::*};
use serde_json::Value;

pub(super) fn selected<'a>(
    ops: &'a [Op],
    path: &str,
    budget: &ExecutionBudget,
) -> Checked<&'a Value> {
    let (id, path) = path.split_once('/').ok_or("bad_path")?;
    let op = ops.iter().find(|op| op.id == id).ok_or("dependency")?;
    let mut value = &op.data.as_ref().ok_or("dependency")?.0;
    for key in path.split('/') {
        budget.ops(1)?;
        value = if value.is_array() {
            value.get(key.parse::<usize>().map_err(|_| "bad_path")?)
        } else {
            value.get(key)
        }
        .ok_or("missing_value")?;
    }
    Ok(value)
}
// Failed data is diagnostic only. It may appear under select, but never
// supply arguments or permission to a dependent operation.
pub(super) fn fetch<'a>(ops: &'a [Op], path: &str, budget: &ExecutionBudget) -> Checked<&'a Value> {
    let (id, _) = path.split_once('/').ok_or("bad_path")?;
    if ops.iter().any(|op| {
        op.id == id
            && matches!(
                op.status,
                OpStatus::Failed | OpStatus::Unknown | OpStatus::Skipped
            )
    }) {
        return Err("dependency");
    }
    selected(ops, path, budget)
}

fn resolve(ops: &[Op], v: &mut Value, budget: &ExecutionBudget) -> Checked<()> {
    budget.ops(1)?;
    match v {
        Value::Object(obj) if obj.contains_key("$from") => {
            let value = fetch(ops, obj["$from"].as_str().ok_or("bad_path")?, budget)?;
            budget.bytes(size(value))?;
            *v = value.clone();
        }
        Value::Object(obj) => {
            for x in obj.values_mut() {
                resolve(ops, x, budget)?
            }
        }
        Value::Array(a) => {
            for x in a {
                resolve(ops, x, budget)?
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn arguments(step: &Step, ops: &[Op], budget: &ExecutionBudget) -> Checked<Value> {
    if let Some(condition) = &step.when {
        let ok = match condition {
            Condition::Equals { at, eq } => {
                if step.tool == PtcTool::Mcp
                    && let Some((id, "mcp/0/status")) = at.split_once('/')
                {
                    let row = fetch(ops, &format!("{id}/mcp/0"), budget)?;
                    if row["server"] != step.args["server"] || row["name"] != step.args["server"] {
                        return Err("condition");
                    }
                }
                let mut v = eq.clone();
                resolve(ops, &mut v, budget)?;
                fetch(ops, at, budget)? == &v
            }
            Condition::Member { path, value } => {
                let mut v = value.clone();
                resolve(ops, &mut v, budget)?;
                let list = fetch(ops, path, budget)?.as_array().ok_or("not_array")?;
                budget.ops(list.len())?;
                list.contains(&v)
            }
        };
        if !ok {
            return Err("condition");
        }
    }
    let mut args = step.args.clone();
    resolve(ops, &mut args, budget)?;
    if size(&args) > INPUT {
        return Err("invalid_args");
    }
    super::validate::arguments(step.tool, &mut args, false)?;
    Ok(args)
}
