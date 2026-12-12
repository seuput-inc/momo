//! Validate on the executing machine, including inbound paired runs. The local page's
//! model pick uses the same selector. Only these fields enter the prompt or argv.
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::control::js::number;
use crate::fs::order::is_js_space;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    pub(super) research_model: String,
    #[serde(default, deserialize_with = "present")]
    default_model: Option<String>,
    pub(super) models: Vec<Model>,
    pub(super) roles: Vec<Role>,
    #[serde(default, deserialize_with = "present")]
    language: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Model {
    pub(super) selector: String,
    provider: String,
    #[serde(default, deserialize_with = "present")]
    name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    context_window: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    cost: Option<Cost>,
    #[serde(default, deserialize_with = "present")]
    intelligence: Option<f64>,
}

#[derive(Deserialize)]
struct Cost {
    #[serde(default, deserialize_with = "present")]
    input: Option<f64>,
    #[serde(default, deserialize_with = "present")]
    output: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct Role {
    pub(super) id: String,
    name: String,
    #[serde(default, deserialize_with = "present")]
    section: Option<String>,
}

// z.optional() admits an omitted field but rejects an explicit null.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub(crate) fn selector(text: &str) -> bool {
    text.split_once('/').is_some_and(|(provider, id)| {
        !provider.is_empty() && !provider.starts_with('-') && !id.is_empty()
    }) && text.encode_utf16().count() <= 200
        && !text.chars().any(is_js_space)
}

impl Request {
    pub(super) fn read(input: Value) -> Result<Self, &'static str> {
        // Serde accepts positional arrays for structs. The page contract accepts
        // objects only, including each model's optional price pair.
        let Some(models) = input["models"].as_array() else {
            return Err("Invalid candidate models");
        };
        if !(1..=500).contains(&models.len())
            || models.iter().any(|model| {
                !model.is_object() || model.get("cost").is_some_and(|cost| !cost.is_object())
            })
        {
            return Err("Invalid candidate models");
        }
        let Some(roles) = input["roles"].as_array() else {
            return Err("Invalid roles");
        };
        if !(1..=40).contains(&roles.len()) || roles.iter().any(|role| !role.is_object()) {
            return Err("Invalid roles");
        }
        let data: Self = serde_json::from_value(input).map_err(|_| "Invalid research fields")?;
        if !selector(&data.research_model)
            || data.default_model.as_deref().is_some_and(|m| !selector(m))
            || data.models.iter().any(|model| !selector(&model.selector))
        {
            return Err("Invalid model selector");
        }
        if data.models.iter().any(|model| !model.valid()) {
            return Err("Invalid candidate models");
        }
        if data.roles.iter().any(|role| !role.valid()) {
            return Err("Invalid role id");
        }
        if let Some(lang) = data.language.as_ref()
            && (lang.is_empty()
                || lang.encode_utf16().count() > 40
                || !lang
                    .chars()
                    .all(|c| momo_services::is_letter(c) || " ()-".contains(c)))
        {
            return Err("Invalid language");
        }
        Ok(data)
    }

    pub(super) fn prompt(&self) -> String {
        let models = self
            .models
            .iter()
            .map(Model::describe)
            .collect::<Vec<_>>()
            .join("\n");
        let default = match &self.default_model {
            Some(id) => format!("The user's current default model is {id}."),
            None => "The user has no default model set.".into(),
        };
        let roles = self.describe_roles();
        let role_ids = self
            .roles
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let selectors = self
            .models
            .iter()
            .map(|m| m.selector.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let language = self.language.as_deref().unwrap_or("English");
        format!(
            r#"You are choosing which model omp (a coding agent) uses for each of its model roles, for the user of Momo.

## Candidate models
Use only these models, written exactly as listed (`provider/id`):
{models}

{default}

## Roles
{roles}

## Task
1. Research current public benchmarks and comparisons for exactly these models: use web_search, then read the most relevant pages. Prefer recent, reputable sources (vendor model cards, independent leaderboards such as coding and agentic benchmarks, price and speed comparisons). Do not research other models.
2. Decide group by group, so a group's roles fit together: within Conversation, Fast is the cheapest and quickest, Thinking the strongest, Default in between. For each role, pick the candidate that best fits its purpose, weighing capability, speed and price. Leave a role out when no candidate fits it; an omitted role keeps its current model.
3. Decide whether the advisor should be enabled: it is worth it when a strong candidate from a different vendor than the default model is available.

## Reply
Reply with ONLY one JSON object: no prose before or after it, no code fence. Shape:
{{"assignments":[{{"role":"<role id>","model":"<provider/id>","reason":"<one sentence>"}}],"advisor":{{"enable":<true or false>,"reason":"<one sentence>"}},"sources":[{{"title":"<page title>","url":"<https URL>"}}],"notes":"<optional, one or two sentences>"}}
- "role" is one of: {role_ids}.
- "model" is one of: {selectors}.
- "sources" lists the pages you actually used.
- Write every "reason" and "notes" in {language}."#
        )
    }

    fn describe_roles(&self) -> String {
        // Same built-ins and order as the page's ROLE_GROUPS (model-role-contracts.ts).
        const GROUPS: &[(&str, &[&str])] = &[
            ("Conversation", &["default", "slow", "smol", "plan"]),
            (
                "Agent work",
                &["task", "advisor", "commit", "tiny", "widget"],
            ),
            (
                "Input & output",
                &["vision", "image", "web", "speech", "dictation", "judge"],
            ),
        ];
        let mut groups = Vec::new();
        for (heading, ids) in GROUPS {
            let lines: Vec<_> = ids
                .iter()
                .flat_map(|id| self.roles.iter().filter(move |role| role.id == *id))
                .map(Role::describe)
                .collect();
            if !lines.is_empty() {
                groups.push(format!("### {heading}\n{}", lines.join("\n")));
            }
        }
        let others: Vec<_> = self
            .roles
            .iter()
            .filter(|r| !GROUPS.iter().any(|(_, ids)| ids.contains(&r.id.as_str())))
            .map(Role::describe)
            .collect();
        if !others.is_empty() {
            groups.push(format!("### Other roles\n{}", others.join("\n")));
        }
        groups.join("\n\n")
    }
}

impl Role {
    fn valid(&self) -> bool {
        (1..=64).contains(&self.id.len())
            && self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
            && self.name.encode_utf16().count() <= 100
            && matches!(self.section.as_deref(), None | Some("chat" | "kind"))
    }

    fn describe(&self) -> String {
        let purpose = match self.id.as_str() {
            "default" => {
                "The main model: it answers every conversation turn and does the coding work unless another role takes over."
            }
            "smol" => {
                "Fast, cheap model for lightweight work (quick lookups, small edits, the model `prewalk` hands implementation to). Speed and price matter more than depth."
            }
            "slow" => {
                "Thinking model for hard reasoning and thorough analysis when the user switches to it. When no advisor model is set, the advisor uses this role's model."
            }
            "vision" => "Reads images when the active model cannot; needs image input.",
            "plan" => {
                "Architect model for plan mode: explores and writes the implementation plan before any edit."
            }
            "commit" => {
                "Writes commit messages and changelog entries (`omp commit`). Short, cheap output is enough."
            }
            "tiny" => {
                "Smallest, cheapest model for trivial background tasks such as session titles. Falls back to the Fast role."
            }
            "task" => {
                "Runs subagents spawned by the task tool; they do delegated coding work in parallel."
            }
            "advisor" => {
                "Second-opinion reviewer: passively reviews every turn of the main agent and injects notes (concerns, blockers). Ideally a strong model from a different vendor than the default model, so it catches different mistakes. It only runs while the advisor is enabled."
            }
            _ => &format!(
                "{} ({} role)",
                self.name,
                self.section.as_deref().unwrap_or("chat")
            ),
        };
        format!("- {} ({}): {purpose}", self.id, self.name)
    }
}

fn tokens(value: f64) -> String {
    if value >= 1_000_000.0 {
        let millions = value / 1_000_000.0;
        // Number(millions.toFixed(2)). At an exact half-cent (an odd eighth
        // for binary floats), JavaScript rounds up and Rust formats to even.
        let rounded = if (millions.fract() * 4.0).fract() == 0.5 {
            (millions * 100.0).round() / 100.0
        } else {
            format!("{millions:.2}").parse().unwrap_or(millions)
        };
        format!("{}M", number(rounded))
    } else if value >= 1_000.0 {
        format!("{}K", number((value / 1_000.0).round()))
    } else {
        number(value)
    }
}

impl Model {
    fn valid(&self) -> bool {
        let nonnegative = |x: f64| x.is_finite() && x >= 0.0;
        (1..=100).contains(&self.provider.encode_utf16().count())
            && self
                .name
                .as_ref()
                .is_none_or(|name| name.encode_utf16().count() <= 200)
            && self.context_window.is_none_or(nonnegative)
            && self.cost.as_ref().is_none_or(|cost| {
                cost.input.is_none_or(nonnegative) && cost.output.is_none_or(nonnegative)
            })
            && self.intelligence.is_none_or(f64::is_finite)
    }

    fn describe(&self) -> String {
        let mut facts = vec![format!("provider {}", self.provider)];
        if let Some(name) = &self.name
            && !name.is_empty()
            && self
                .selector
                .split_once('/')
                .is_some_and(|(_, id)| id != name)
        {
            facts.push(format!("name \"{name}\""));
        }
        if let Some(window) = self.context_window
            && window > 0.0
        {
            facts.push(format!("context window {} tokens", tokens(window)));
        }
        if let Some(Cost {
            input: Some(input),
            output: Some(output),
        }) = self.cost
        {
            facts.push(format!(
                "${} input / ${} output per 1M tokens",
                number(input),
                number(output)
            ));
        }
        if let Some(score) = self.intelligence {
            facts.push(format!(
                "catalog intelligence score {}",
                number(if score.fract() == -0.5 {
                    score.ceil()
                } else {
                    score.round()
                })
            ));
        }
        format!("- {} ({})", self.selector, facts.join("; "))
    }
}
