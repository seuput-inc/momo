//! A cell is a sequence of assignments, one per line. Only source code
//! supplied with this request is compiled. Stored values and tool projections
//! are data, never code, tool names, arguments or conditions.
use super::{budget::*, evaluate, plan::Step, result::Op, validate};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use tokio::time::Instant;

pub(super) type Variables = BTreeMap<String, Value>;

#[derive(Deserialize)]
#[serde(try_from = "String")]
pub(super) struct Program {
    pub reset: bool,
    lines: Vec<(String, Expression)>,
}

enum Input {
    Literal(Value),
    Variable(String),
    Projection(String),
}

enum Expression {
    Load(Input),
    Filter(String, String, Input),
    Map(String, String),
    Count(String),
    Sum(String),
    Add(String, Input),
    Drop,
}

pub(super) fn identifier(text: &str) -> Checked<String> {
    if matches!(text, "null" | "true" | "false")
        || !validate::name(text)
        || !text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
    {
        return Err("invalid_variable");
    }
    Ok(text.to_owned())
}

fn split(text: &str) -> Checked<(String, &str)> {
    let (name, rest) = text
        .split_once(char::is_whitespace)
        .ok_or("invalid_expression")?;
    Ok((identifier(name)?, rest.trim_start()))
}

impl Input {
    fn parse(text: &str) -> Checked<Self> {
        if let Some(path) = text.strip_prefix('@') {
            return Ok(Self::Projection(path.into()));
        }
        if let Ok(value) = serde_json::from_str(text) {
            return Ok(Self::Literal(value));
        }
        Ok(Self::Variable(identifier(text)?))
    }

    fn read<'a>(
        &'a self,
        vars: &'a Variables,
        ops: &'a [Op],
        budget: &ExecutionBudget,
    ) -> Checked<&'a Value> {
        match self {
            Self::Literal(v) => Ok(v),
            Self::Variable(name) => vars.get(name).ok_or("missing_variable"),
            Self::Projection(path) => evaluate::fetch(ops, path, budget),
        }
    }
}

impl TryFrom<String> for Program {
    type Error = &'static str;

    fn try_from(code: String) -> Checked<Self> {
        let mut program = Self {
            reset: false,
            lines: Vec::new(),
        };
        for line in code.lines().map(str::trim).filter(|line| !line.is_empty()) {
            if line == "reset" && program.lines.is_empty() && !program.reset {
                program.reset = true;
                continue;
            }
            if let Some(name) = line.strip_prefix("drop ") {
                program
                    .lines
                    .push((identifier(name.trim())?, Expression::Drop));
                continue;
            }
            let (target, expr) = line.split_once('=').ok_or("invalid_expression")?;
            let expr = expr.trim();
            let instruction = match expr.split_once(char::is_whitespace) {
                Some(("filter", args)) => {
                    let (list, args) = split(args.trim_start())?;
                    let (field, value) = split(args)?;
                    Expression::Filter(list, field, Input::parse(value)?)
                }
                Some(("map", args)) => {
                    let (list, field) = split(args.trim_start())?;
                    Expression::Map(list, identifier(field)?)
                }
                Some(("count", name)) => Expression::Count(identifier(name.trim())?),
                Some(("sum", name)) => Expression::Sum(identifier(name.trim())?),
                Some(("add", args)) => {
                    let (name, value) = split(args.trim_start())?;
                    Expression::Add(name, Input::parse(value)?)
                }
                _ => Expression::Load(Input::parse(expr)?),
            };
            program
                .lines
                .push((identifier(target.trim())?, instruction));
        }
        if !program.reset && program.lines.is_empty() {
            return Err("empty_program");
        }
        Ok(program)
    }
}

fn integer(value: &Value) -> Checked<i64> {
    value.as_i64().ok_or("not_integer")
}

fn add(a: i64, b: i64) -> Checked<i64> {
    a.checked_add(b).ok_or("overflow")
}

// A compact JSON array can hold many heap allocations. Charge every
// node before copying, including nested containers, and bound snapshot depth.
fn copy_value(value: &Value, budget: &ExecutionBudget) -> Checked<Value> {
    fn charge(value: &Value, budget: &ExecutionBudget, remaining: usize) -> Checked<()> {
        budget.ops(1)?;
        let next = remaining.checked_sub(1).ok_or("max_depth")?;
        match value {
            Value::Array(a) => a.iter().try_for_each(|v| charge(v, budget, next)),
            Value::Object(o) => o.values().try_for_each(|v| charge(v, budget, next)),
            _ => Ok(()),
        }
    }
    charge(value, budget, DEPTH)?;
    budget.bytes(size(value) + 1)?;
    Ok(value.clone())
}

impl Program {
    pub fn validate(&self, steps: &[Step]) -> Checked<()> {
        for (_, expression) in &self.lines {
            if let Expression::Load(Input::Projection(path))
            | Expression::Filter(_, _, Input::Projection(path))
            | Expression::Add(_, Input::Projection(path)) = expression
            {
                validate::path(steps, path)?;
            }
        }
        Ok(())
    }

    pub fn run(
        &self,
        vars: &mut Variables,
        ops: &[Op],
        budget: &ExecutionBudget,
        deadline: Instant,
    ) -> Checked<()> {
        for (name, expr) in &self.lines {
            if Instant::now() >= deadline {
                return Err("timeout");
            }
            budget.ops(1)?;
            let read = |name: &str| vars.get(name).ok_or("missing_variable");
            let rows = |name: &str| -> Checked<_> {
                let rows = read(name)?.as_array().ok_or("not_array")?;
                budget.ops(rows.len())?;
                Ok(rows)
            };
            let value = match expr {
                Expression::Drop => {
                    vars.remove(name);
                    continue;
                }
                Expression::Load(input) => {
                    let value = input.read(vars, ops, budget)?;
                    copy_value(value, budget)?
                }
                Expression::Count(list) => {
                    Value::from(read(list)?.as_array().ok_or("not_array")?.len())
                }
                Expression::Add(left, right) => Value::from(add(
                    integer(read(left)?)?,
                    integer(right.read(vars, ops, budget)?)?,
                )?),
                Expression::Sum(list) => {
                    Value::from(rows(list)?.iter().try_fold(0, |n, x| add(n, integer(x)?))?)
                }
                Expression::Map(list, field) | Expression::Filter(list, field, _) => {
                    let rows = rows(list)?;
                    let predicate = match expr {
                        Expression::Filter(_, _, input) => Some(input.read(vars, ops, budget)?),
                        _ => None,
                    };
                    let mut values = Vec::new();
                    for row in rows {
                        let field = row.get(field).ok_or("missing_value")?;
                        let item = match predicate {
                            Some(expected) if expected != field => continue,
                            Some(_) => row,
                            None => field,
                        };
                        values.push(copy_value(item, budget)?);
                    }
                    Value::Array(values)
                }
            };
            vars.insert(name.clone(), value);
        }
        Ok(())
    }
}
