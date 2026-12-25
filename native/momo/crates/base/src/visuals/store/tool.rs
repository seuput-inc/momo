//! `gui_visualize`, the agent's host tool: what its arguments may be (the schema in `src/shared/visualize-tool.json`,
//! which main lists to the agent) and the text the agent reads. The core's `ipc::preview::Visualize` does what needs a
//! window (`crates/core/src/ipc/preview.rs`): reveal a visual, run the Preview check, look at a page, wait for the
//! user's choice and close pages. A step answers either the agent's text (and what is still done with it) or what must
//! be looked at first; the step is then taken again with what was `seen` (or what the Preview check found on an opened
//! page), and only the wording comes back.
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Input, Kind, Record};

/// The schema main lists the tool with; the limits below must match it (pinned by the tests).
#[cfg(test)]
const DEFINITION: &str = include_str!("../../../../../../../src/shared/visualize-tool.json");
const TOOL: &str = "gui_visualize";
const CHOICE_DEFAULT_SECONDS: u64 = 120;
const CHOICE_SECONDS: std::ops::RangeInclusive<u64> = 10..=600;
const MAX_TARGET: usize = 4096;
const MAX_LABEL: usize = 120;

/// The agent's call, checked as main's former zod schema did: strings trimmed where it trimmed them, unknown keys
/// ignored.
pub(super) enum Action {
    Open(Input),
    Check(String),
    Choose { visual: String, seconds: u64 },
    Close(String),
}

impl Action {
    pub(super) fn parse(args: &Value) -> Result<Action, String> {
        let text = |key: &str| match args.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err(format!("{key} must be a string")),
        };
        let bounded = |key: &str, max: usize| -> Result<Option<String>, String> {
            text(key)?
                .map(|s| {
                    let s = s.trim();
                    (1..=max)
                        .contains(&s.chars().count())
                        .then(|| s.to_owned())
                        .ok_or_else(|| format!("{key} must be 1 to {max} characters"))
                })
                .transpose()
        };
        let visual = || {
            text("visual")?
                .map(str::to_owned)
                .ok_or("visual is required".to_owned())
        };
        Ok(match text("action").ok().flatten() {
            Some("open") => Action::Open(Input {
                target: bounded("target", MAX_TARGET)?,
                html: match text("html")? {
                    Some("") => return Err("html must not be empty".into()),
                    html => html.map(str::to_owned),
                },
                label: bounded("label", MAX_LABEL)?,
                visual: text("visual")?.map(str::to_owned),
            }),
            Some("check") => Action::Check(visual()?),
            Some("close") => Action::Close(visual()?),
            Some("choose") => Action::Choose {
                visual: visual()?,
                seconds: match args.get("timeout_seconds") {
                    None => CHOICE_DEFAULT_SECONDS,
                    Some(n) => n
                        .as_f64()
                        .filter(|n| n.fract() == 0.0)
                        .map(|n| n as u64)
                        .filter(|n| CHOICE_SECONDS.contains(n))
                        .ok_or_else(|| {
                            format!(
                                "timeout_seconds must be a whole number from {} to {}",
                                CHOICE_SECONDS.start(),
                                CHOICE_SECONDS.end()
                            )
                        })?,
                },
            },
            _ => return Err("action must be one of open, check, choose, close".into()),
        })
    }

    /// The visual a call other than `open` names.
    pub(super) fn visual(&self) -> Option<&str> {
        match self {
            Action::Open(_) => None,
            Action::Check(id) | Action::Close(id) | Action::Choose { visual: id, .. } => Some(id),
        }
    }
}

/// What was seen when a step asked to look: the page showing the visual (the shell's `previewTabs.visual` `inspect`,
/// null when none is on screen), the user's choice (`choose`) or what the Preview check found on an opened page
/// (preview-check.ts), whose hint main puts under the open's text.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Seen {
    Page(Option<PageSeen>),
    Choice(Choice),
    Check(Checked),
}

/// What the Preview check found: the judge saw an error message or a blank page, or a native judge was there but the
/// page went unjudged.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Checked {
    Error,
    Blank,
    Unchecked,
}

#[derive(Deserialize)]
pub(super) struct PageSeen {
    title: String,
    url: String,
    loading: bool,
    problems: Vec<Problem>,
}

#[derive(Deserialize)]
struct Problem {
    level: String,
    message: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    line: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Choice {
    Picked { value: String, text: String },
    Why(String),
}

/// The agent's text: `isError` and, as main does with it, the visual to `reveal`, the version to `check` (the Preview
/// check, whose hint main asks for with what it found, `Seen::Check`) and the visual whose pages to `close`.
pub(super) fn said(text: impl Into<String>, error: bool) -> Value {
    json!({ "text": text.into(), "isError": error })
}

pub(super) fn invalid(reason: &str) -> Value {
    said(format!("Invalid {TOOL} arguments: {reason}"), true)
}

pub(super) fn not_in_tab(id: &str) -> Value {
    said(format!("No visual {id} in this tab"), true)
}

pub(super) fn opened(record: &Record, added: bool) -> Value {
    let version = super::display::latest(record);
    let version_text = match (record.kind, added) {
        (Kind::Url, _) => String::new(),
        (_, true) => format!(", version {version}"),
        (_, false) => format!(", version {version} (unchanged)"),
    };
    let mut answer = said(
        format!(
            "Showing \"{}\" in the user's Preview panel (visual {}{version_text}). The user may comment on it; their \
             comments come as a message.",
            record.label, record.id
        ),
        false,
    );
    answer["reveal"] = json!(record.id);
    answer["check"] =
        json!({ "visual": record.id, "version": version, "capture": record.kind != Kind::Url });
    answer
}

pub(super) fn closed(id: &str) -> Value {
    let mut answer = said(format!("Closed visual {id}."), false);
    answer["close"] = json!(id);
    answer
}

/// What main must look at before the call can be answered: the page (`check`) or the user's choice (`choose`).
pub(super) fn look(action: &Action) -> Option<Value> {
    match action {
        Action::Check(id) => Some(json!({ "inspect": id })),
        Action::Choose { visual, seconds } => {
            Some(json!({ "choose": visual, "timeoutMs": seconds * 1000 }))
        }
        Action::Open(_) | Action::Close(_) => None,
    }
}

/// The text for what main saw.
pub(super) fn seen(seen: Seen) -> Value {
    match seen {
        Seen::Page(None) => said(
            "The visual is not on screen now (its tab or the Preview panel is closed).",
            false,
        ),
        Seen::Page(Some(page)) => {
            let problems = if page.problems.is_empty() {
                "No console errors or warnings.".to_owned()
            } else {
                page.problems
                    .iter()
                    .map(|p| {
                        let at = if p.source.is_empty() {
                            String::new()
                        } else {
                            format!(" ({}:{})", p.source, p.line)
                        };
                        format!("- {}: {}{at}", p.level, p.message)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let title = if page.title.is_empty() {
                "(none)"
            } else {
                &page.title
            };
            let loading = if page.loading { "\nStill loading." } else { "" };
            said(
                format!("Title: {title}\nAddress: {}{loading}\n{problems}", page.url),
                false,
            )
        }
        Seen::Choice(Choice::Picked { value, text }) => {
            let text = if text.is_empty() {
                String::new()
            } else {
                format!(" ({text})")
            };
            said(format!("The user chose \"{value}\"{text}."), false)
        }
        Seen::Choice(Choice::Why(why)) => match why.as_str() {
            "none" => said(
                "The visual is not on screen, so the user cannot choose now.",
                true,
            ),
            "agent" => said(
                "Your browser tool is driving that page; choices count only from the user.",
                true,
            ),
            "timeout" => said("The user did not choose in time.", false),
            "closed" => said("The visual was closed before the user chose.", false),
            other => said(format!("Unknown choice outcome: {other}"), true),
        },
        Seen::Check(Checked::Unchecked) => said(
            "Preview check: could not check the page in time, so nobody has seen how it looks. Look at it with \
             gui_visualize before you rely on it.",
            false,
        ),
        Seen::Check(checked) => {
            let saw = match checked {
                Checked::Error => "the page shows an error message.",
                _ => "the page looks blank (nothing rendered).",
            };
            said(
                format!("Preview check: {saw} Look at it with {TOOL} or fix the page."),
                false,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: Value) -> Result<Action, String> {
        Action::parse(&args)
    }

    #[test]
    fn the_limits_are_the_schema_main_lists() {
        let definition: Value = serde_json::from_str(DEFINITION).unwrap();
        assert_eq!(definition["name"], TOOL);
        let parameters = &definition["parameters"];
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["action"]));
        assert_eq!(
            parameters["properties"]["action"]["enum"],
            json!(["open", "check", "choose", "close"])
        );
        let timeout = &parameters["properties"]["timeout_seconds"];
        assert_eq!(timeout["minimum"], *CHOICE_SECONDS.start());
        assert_eq!(timeout["maximum"], *CHOICE_SECONDS.end());
        assert!(
            timeout["description"]
                .as_str()
                .unwrap()
                .contains(&format!("default {CHOICE_DEFAULT_SECONDS}"))
        );
    }

    #[test]
    fn arguments_are_checked_as_the_schema_says() {
        let Ok(Action::Open(Input {
            target,
            label,
            html,
            visual,
        })) = parse(
            json!({ "action": "open", "target": "  a.html ", "label": " Chart ", "extra": 1 }),
        )
        else {
            panic!("open")
        };
        assert_eq!(
            (target.as_deref(), label.as_deref()),
            (Some("a.html"), Some("Chart"))
        );
        assert_eq!((html, visual), (None, None));
        let Ok(Action::Choose { visual, seconds }) =
            parse(json!({ "action": "choose", "visual": "v" }))
        else {
            panic!("choose")
        };
        assert_eq!((visual.as_str(), seconds), ("v", CHOICE_DEFAULT_SECONDS));
        assert!(matches!(
            parse(json!({ "action": "choose", "visual": "v", "timeout_seconds": 30.0 })),
            Ok(Action::Choose { seconds: 30, .. })
        ));
        for refused in [
            json!({}),
            json!({ "action": "nope" }),
            json!({ "action": 1 }),
            json!({ "action": "check" }),
            json!({ "action": "close", "visual": 3 }),
            json!({ "action": "open", "target": "   " }),
            json!({ "action": "open", "target": "x".repeat(MAX_TARGET + 1) }),
            json!({ "action": "open", "label": "x".repeat(MAX_LABEL + 1) }),
            json!({ "action": "open", "html": "" }),
            json!({ "action": "open", "visual": null }),
            json!({ "action": "choose", "visual": "v", "timeout_seconds": 9 }),
            json!({ "action": "choose", "visual": "v", "timeout_seconds": 601 }),
            json!({ "action": "choose", "visual": "v", "timeout_seconds": 10.5 }),
            json!({ "action": "choose", "visual": "v", "timeout_seconds": "60" }),
        ] {
            assert!(parse(refused.clone()).is_err(), "{refused}");
        }
        assert_eq!(
            invalid("action must be one of open, check, choose, close")["text"],
            "Invalid gui_visualize arguments: action must be one of open, check, choose, close"
        );
    }

    #[test]
    fn what_main_saw_is_worded_for_the_agent() {
        let seen = |value: Value| super::seen(serde_json::from_value(value).unwrap());
        assert_eq!(
            seen(json!({ "page": {
                "title": "", "url": "omp-visual://x", "loading": true,
                "problems": [
                    { "level": "error", "message": "boom", "source": "app.js", "line": 3 },
                    { "level": "warning", "message": "meh", "source": "", "line": 0 },
                ],
            } })),
            said(
                "Title: (none)\nAddress: omp-visual://x\nStill loading.\n- error: boom (app.js:3)\n- warning: meh",
                false
            )
        );
        assert_eq!(
            seen(
                json!({ "page": { "title": "One", "url": "u", "loading": false, "problems": [] } })
            )["text"],
            "Title: One\nAddress: u\nNo console errors or warnings."
        );
        assert_eq!(seen(json!({ "page": null }))["isError"], false);
        assert_eq!(
            seen(json!({ "choice": { "value": "b", "text": "Option B" } })),
            said("The user chose \"b\" (Option B).", false)
        );
        assert_eq!(
            seen(json!({ "choice": { "value": "b", "text": "" } }))["text"],
            "The user chose \"b\"."
        );
        assert_eq!(seen(json!({ "choice": "none" }))["isError"], true);
        assert_eq!(seen(json!({ "choice": "agent" }))["isError"], true);
        assert_eq!(seen(json!({ "choice": "timeout" }))["isError"], false);
        assert_eq!(seen(json!({ "choice": "closed" }))["isError"], false);
        assert_eq!(
            seen(json!({ "check": "error" })),
            said(
                "Preview check: the page shows an error message. Look at it with gui_visualize or fix the page.",
                false
            )
        );
        assert_eq!(
            seen(json!({ "check": "blank" }))["text"],
            "Preview check: the page looks blank (nothing rendered). Look at it with gui_visualize or fix the page."
        );
        assert_eq!(
            seen(json!({ "check": "unchecked" }))["text"],
            "Preview check: could not check the page in time, so nobody has seen how it looks. Look at it with \
             gui_visualize before you rely on it."
        );
        assert!(serde_json::from_value::<Seen>(json!({ "check": "fine" })).is_err());
    }
}
