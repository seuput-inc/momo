//! The JSON-Schema check of one component against `a2ui-schema.json`, the part the OMP bridge gets from stock's
//! validator (`checkEnvelope` in `a2ui-core.ts`): the `Dynamic*` value shapes, `@checks` rules, function calls and
//! their arguments, and the inner fields of `Chart.series`, `Tabs.tabs`, `ChoicePicker.options` and the like.
//!
//! It walks the keywords the generated schema uses (`$ref`, `type`, `const`, `enum`, `required`, `properties`,
//! `patternProperties`, `additionalProperties`, `unevaluatedProperties`, `propertyNames`, `items`, `minItems`,
//! `maxItems`, `minimum`, `maximum`, `exclusiveMinimum`, `allOf`, `anyOf`, `oneOf`, `not`, `if`/`then`/`else`,
//! `pattern`); annotations (`description`, `default`, `format`, `discriminator`, …) check nothing, as in stock. The
//! schema's two patterns are matched by hand (no regex engine ships in the core): the UAX #31 identifier rule and
//! `^@([^@]|$)` (a reserved `@` key); any other pattern is not enforced.

use std::collections::HashSet;

use serde_json::{Map, Value};

use super::is_uax31_ident;

/// Nesting the walk follows at most: deeper values are the message cap's to refuse.
const MAX_WALK_DEPTH: usize = 64;

/// One schema failure: where under the checked value, what is wrong, and whether it came from a failed `oneOf`/`anyOf`
/// branch (a guess at what was meant, shown only when nothing more direct is wrong).
#[derive(Clone, Debug)]
pub(super) struct Issue {
    pub path: Vec<String>,
    pub message: String,
    pub from_union: bool,
}

pub(super) struct Validator<'a> {
    defs: &'a Map<String, Value>,
}

impl<'a> Validator<'a> {
    pub(super) fn new(defs: &'a Map<String, Value>) -> Self {
        Self { defs }
    }

    /// Every issue of `value` against `schema`, with paths relative to `value`.
    pub(super) fn issues(&self, schema: &Value, value: &Value) -> Vec<Issue> {
        let mut out = Vec::new();
        let mut path = Vec::new();
        self.walk(schema, value, &mut path, &mut out, 0);
        out
    }

    fn def(&self, reference: &str) -> Option<&'a Value> {
        self.defs.get(reference.strip_prefix("#/$defs/")?)
    }

    /// Checks `value` at `path` against `schema`, adding issues to `out`; returns the property names of an object value
    /// the schema evaluated (for `unevaluatedProperties`).
    fn walk(
        &self,
        schema: &Value,
        value: &Value,
        path: &mut Vec<String>,
        out: &mut Vec<Issue>,
        depth: usize,
    ) -> HashSet<String> {
        let mut evaluated = HashSet::new();
        let issue = |out: &mut Vec<Issue>, path: &[String], message: String| {
            out.push(Issue {
                path: path.to_vec(),
                message,
                from_union: false,
            });
        };
        let node = match schema {
            Value::Bool(true) => return evaluated,
            Value::Bool(false) => {
                issue(out, path, "Nothing is allowed here.".to_owned());
                return evaluated;
            }
            Value::Object(node) => node,
            _ => return evaluated,
        };
        if depth > MAX_WALK_DEPTH {
            return evaluated;
        }
        let start = out.len();

        if let Some(target) = node
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| self.def(r))
        {
            evaluated.extend(self.walk(target, value, path, out, depth + 1));
        }
        if let Some(expected) = node.get("type")
            && !matches_type(expected, value)
        {
            issue(out, path, format!("Expected {}.", describe_type(expected)));
            // A value of the wrong type fails every other keyword too: say only this.
            return evaluated;
        }
        if let Some(expected) = node.get("const")
            && expected != value
        {
            issue(out, path, format!("Expected {expected}."));
        }
        if let Some(options) = node.get("enum").and_then(Value::as_array)
            && !options.contains(value)
        {
            let listed: Vec<String> = options.iter().map(Value::to_string).collect();
            issue(
                out,
                path,
                format!("Expected one of: {}.", listed.join(", ")),
            );
        }
        if let Some(number) = value.as_f64() {
            if let Some(min) = node.get("minimum").and_then(Value::as_f64)
                && number < min
            {
                issue(out, path, format!("Must be at least {min}."));
            }
            if let Some(max) = node.get("maximum").and_then(Value::as_f64)
                && number > max
            {
                issue(out, path, format!("Must be at most {max}."));
            }
            if let Some(min) = node.get("exclusiveMinimum").and_then(Value::as_f64)
                && number <= min
            {
                issue(out, path, format!("Must be more than {min}."));
            }
        }
        if let Some(text) = value.as_str()
            && let Some(pattern) = node.get("pattern").and_then(Value::as_str)
            && pattern_matches(pattern, text) == Some(false)
        {
            issue(
                out,
                path,
                format!("\"{text}\" does not have the expected form."),
            );
        }
        if let Some(items) = value.as_array() {
            if let Some(min) = node.get("minItems").and_then(Value::as_u64)
                && (items.len() as u64) < min
            {
                issue(out, path, format!("Needs at least {min} item(s)."));
            }
            if let Some(max) = node.get("maxItems").and_then(Value::as_u64)
                && (items.len() as u64) > max
            {
                issue(out, path, format!("Takes at most {max} item(s)."));
            }
            if let Some(item_schema) = node.get("items") {
                for (index, item) in items.iter().enumerate() {
                    path.push(index.to_string());
                    self.walk(item_schema, item, path, out, depth + 1);
                    path.pop();
                }
            }
        }
        if let Some(object) = value.as_object() {
            evaluated.extend(self.walk_object(node, object, path, out, depth));
        }

        if let Some(parts) = node.get("allOf").and_then(Value::as_array) {
            for part in parts {
                evaluated.extend(self.walk(part, value, path, out, depth + 1));
            }
        }
        if let Some(branches) = node.get("anyOf").and_then(Value::as_array) {
            let tried = self.branches(branches, value, path, depth);
            let passed: Vec<_> = tried
                .iter()
                .filter(|(_, issues)| issues.is_empty())
                .collect();
            if passed.is_empty() {
                self.union_failed(branches, &tried, path, out);
            } else {
                for (keys, _) in passed {
                    evaluated.extend(keys.iter().cloned());
                }
            }
        }
        if let Some(branches) = node.get("oneOf").and_then(Value::as_array) {
            let tried = self.branches(branches, value, path, depth);
            let passed: Vec<_> = tried
                .iter()
                .filter(|(_, issues)| issues.is_empty())
                .collect();
            match passed.as_slice() {
                [] => self.union_failed(branches, &tried, path, out),
                [(keys, _)] => evaluated.extend(keys.iter().cloned()),
                _ => issue(
                    out,
                    path,
                    "Matches more than one of its allowed forms; make it one of them.".to_owned(),
                ),
            }
        }
        if let Some(negated) = node.get("not") {
            let mut scratch = Vec::new();
            self.walk(negated, value, &mut path.clone(), &mut scratch, depth + 1);
            if scratch.is_empty() {
                issue(out, path, "This value is not allowed here.".to_owned());
            }
        }
        if let Some(condition) = node.get("if") {
            let mut scratch = Vec::new();
            self.walk(condition, value, &mut path.clone(), &mut scratch, depth + 1);
            let next = if scratch.is_empty() {
                node.get("then")
            } else {
                node.get("else")
            };
            if let Some(next) = next {
                evaluated.extend(self.walk(next, value, path, out, depth + 1));
            }
        }
        // Keys a failed branch would have evaluated are no news once that failure is told.
        if out.len() == start
            && let Some(object) = value.as_object()
            && let Some(rule) = node.get("unevaluatedProperties")
        {
            for (key, item) in object {
                if evaluated.contains(key) {
                    continue;
                }
                path.push(key.clone());
                if rule == &Value::Bool(false) {
                    issue(out, path, format!("No property \"{key}\" here."));
                } else {
                    self.walk(rule, item, path, out, depth + 1);
                }
                path.pop();
                evaluated.insert(key.clone());
            }
        }
        evaluated
    }

    fn walk_object(
        &self,
        node: &Map<String, Value>,
        object: &Map<String, Value>,
        path: &mut Vec<String>,
        out: &mut Vec<Issue>,
        depth: usize,
    ) -> HashSet<String> {
        let mut evaluated = HashSet::new();
        if let Some(required) = node.get("required").and_then(Value::as_array) {
            for name in required.iter().filter_map(Value::as_str) {
                if !object.contains_key(name) {
                    path.push(name.to_owned());
                    out.push(Issue {
                        path: path.clone(),
                        message: format!("Missing required property \"{name}\"."),
                        from_union: false,
                    });
                    path.pop();
                }
            }
        }
        let properties = node.get("properties").and_then(Value::as_object);
        let patterns = node.get("patternProperties").and_then(Value::as_object);
        for (key, item) in object {
            let mut matched = false;
            path.push(key.clone());
            if let Some(schema) = properties.and_then(|p| p.get(key)) {
                matched = true;
                self.walk(schema, item, path, out, depth + 1);
            }
            for (pattern, schema) in patterns.into_iter().flatten() {
                if pattern_matches(pattern, key) == Some(true) {
                    matched = true;
                    self.walk(schema, item, path, out, depth + 1);
                }
            }
            if let Some(names) = node.get("propertyNames") {
                let mut scratch = Vec::new();
                self.walk(
                    names,
                    &Value::String(key.clone()),
                    path,
                    &mut scratch,
                    depth + 1,
                );
                if !scratch.is_empty() {
                    out.push(Issue {
                        path: path.clone(),
                        message: format!("Property name \"{key}\" is not allowed here."),
                        from_union: false,
                    });
                }
            }
            if matched {
                evaluated.insert(key.clone());
            } else if let Some(rule) = node.get("additionalProperties") {
                if rule == &Value::Bool(false) {
                    out.push(Issue {
                        path: path.clone(),
                        message: format!("No property \"{key}\" here."),
                        from_union: false,
                    });
                } else {
                    self.walk(rule, item, path, out, depth + 1);
                }
                evaluated.insert(key.clone());
            }
            path.pop();
        }
        evaluated
    }

    /// Each branch of a union checked on its own: the keys it evaluated and its issues.
    fn branches(
        &self,
        branches: &[Value],
        value: &Value,
        path: &[String],
        depth: usize,
    ) -> Vec<(HashSet<String>, Vec<Issue>)> {
        branches
            .iter()
            .map(|branch| {
                let mut issues = Vec::new();
                let keys = self.walk(branch, value, &mut path.to_vec(), &mut issues, depth + 1);
                (keys, issues)
            })
            .collect()
    }

    /// No branch of a union fits. When every branch failed on the value itself (its type, a missing key), one direct
    /// issue lists the allowed forms; otherwise the branches that got further say why, as guesses.
    fn union_failed(
        &self,
        branches: &[Value],
        tried: &[(HashSet<String>, Vec<Issue>)],
        path: &[String],
        out: &mut Vec<Issue>,
    ) {
        let shallow = |issues: &[Issue]| issues.iter().all(|i| i.path.len() <= path.len() + 1);
        let deeper: Vec<&Issue> = tried
            .iter()
            .filter(|(_, issues)| !shallow(issues))
            .flat_map(|(_, issues)| issues.iter())
            .collect();
        if deeper.is_empty() {
            let forms: Vec<String> = branches.iter().map(|b| self.describe(b)).collect();
            out.push(Issue {
                path: path.to_vec(),
                message: format!("Expected {}.", join_or(&forms)),
                from_union: false,
            });
            return;
        }
        out.extend(deeper.into_iter().map(|issue| Issue {
            from_union: true,
            ..issue.clone()
        }));
    }

    /// A short name of what a schema accepts, for "Expected …" messages.
    fn describe(&self, schema: &Value) -> String {
        let Some(node) = schema.as_object() else {
            return "a value".to_owned();
        };
        if let Some(reference) = node.get("$ref").and_then(Value::as_str) {
            return match reference.strip_prefix("#/$defs/") {
                Some("DataBinding") => r#"a {"@path": "/pointer"} binding"#.to_owned(),
                Some("catalog_anyFunction") => "a catalog function call".to_owned(),
                Some("catalog_anyComponent") => "a catalog component".to_owned(),
                Some("IndexSystemFunction") => r#"an "@index" call"#.to_owned(),
                Some("FunctionCall") => {
                    r#"a {"@call": name, "args": {...}} function call"#.to_owned()
                }
                Some(name) if name.starts_with("catalog_function_") => format!(
                    r#"a "{}" call"#,
                    name.trim_start_matches("catalog_function_")
                ),
                Some(name) => match self.def(reference) {
                    Some(target) if !name.starts_with("catalog_") => self.describe(target),
                    _ => name.to_owned(),
                },
                None => "a value".to_owned(),
            };
        }
        if let Some(expected) = node.get("const") {
            return expected.to_string();
        }
        if let Some(required) = node.get("required").and_then(Value::as_array)
            && let [Value::String(key)] = required.as_slice()
            && node.get("type").and_then(Value::as_str) == Some("object")
        {
            return format!(r#"an object with "{key}""#);
        }
        match node.get("type") {
            Some(Value::String(kind)) if kind == "array" => {
                match node.get("items").map(|items| self.describe(items)) {
                    Some(item) => format!("an array of {}", plural(&item)),
                    None => "an array".to_owned(),
                }
            }
            Some(expected) => describe_type(expected),
            None => node
                .get("oneOf")
                .or_else(|| node.get("anyOf"))
                .and_then(Value::as_array)
                .map_or_else(
                    || "a value".to_owned(),
                    |branches| {
                        let forms: Vec<String> =
                            branches.iter().map(|b| self.describe(b)).collect();
                        join_or(&forms)
                    },
                ),
        }
    }
}

/// The issues worth showing (`pickIssues` in `a2ui-core.ts`): direct ones first, else the deepest guesses; three at most.
pub(super) fn pick_issues(issues: Vec<Issue>) -> Vec<Issue> {
    let direct: Vec<Issue> = issues.iter().filter(|i| !i.from_union).cloned().collect();
    if !direct.is_empty() {
        return direct.into_iter().take(3).collect();
    }
    let deepest = issues.iter().map(|i| i.path.len()).max().unwrap_or(0);
    issues
        .into_iter()
        .filter(|i| i.path.len() == deepest)
        .take(3)
        .collect()
}

fn matches_type(expected: &Value, value: &Value) -> bool {
    match expected {
        Value::String(kind) => is_type(kind, value),
        Value::Array(kinds) => kinds
            .iter()
            .filter_map(Value::as_str)
            .any(|kind| is_type(kind, value)),
        _ => true,
    }
}

fn is_type(kind: &str, value: &Value) -> bool {
    match kind {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
        }
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn describe_type(expected: &Value) -> String {
    let name = |kind: &str| match kind {
        "string" => "a string",
        "number" => "a number",
        "integer" => "an integer",
        "boolean" => "true or false",
        "array" => "an array",
        "object" => "an object",
        "null" => "null",
        _ => "a value",
    };
    match expected {
        Value::String(kind) => name(kind).to_owned(),
        Value::Array(kinds) => {
            let forms: Vec<String> = kinds
                .iter()
                .filter_map(Value::as_str)
                .map(|k| name(k).to_owned())
                .collect();
            join_or(&forms)
        }
        _ => "a value".to_owned(),
    }
}

fn plural(form: &str) -> String {
    form.strip_prefix("a ")
        .or_else(|| form.strip_prefix("an "))
        .map_or_else(|| form.to_owned(), |rest| format!("{rest}s"))
}

fn join_or(forms: &[String]) -> String {
    match forms {
        [] => "a value".to_owned(),
        [one] => one.clone(),
        [head @ .., last] => format!("{} or {last}", head.join(", ")),
    }
}

/// Whether `text` matches one of the schema's patterns; `None` for a pattern this walk does not know.
fn pattern_matches(pattern: &str, text: &str) -> Option<bool> {
    match pattern {
        r"^[\p{XID_Start}_][\p{XID_Continue}]*$" => Some(is_uax31_ident(text)),
        "^@([^@]|$)" => {
            let mut chars = text.chars();
            Some(chars.next() == Some('@') && chars.next() != Some('@'))
        }
        _ => None,
    }
}
