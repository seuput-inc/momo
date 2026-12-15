//! Only the declarative plan is deserializable. No caller, permissions or budgets on the wire.
use super::super::types::Tool;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub steps: Vec<Step>,
    pub select: Option<Vec<String>>,
    pub request_id: Option<String>,
    pub timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub id: String,
    pub tool: PtcTool,
    pub args: Value,
    pub group: Option<String>,
    pub when: Option<Condition>,
    /// Filled by preflight. Counts the prefix that must finish before this read.
    #[serde(skip)]
    pub after: usize,
    #[serde(skip)]
    pub depth: usize,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub(super) enum Condition {
    Equals {
        at: String,
        eq: Value,
    },
    Member {
        #[serde(rename = "in")]
        path: String,
        value: Value,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub(super) enum PtcTool {
    #[serde(rename = "momo_sessions")]
    Sessions,
    #[serde(rename = "momo_item")]
    Item,
    #[serde(rename = "momo_compare")]
    Compare,
    #[serde(rename = "momo_merge")]
    Merge,
    #[serde(rename = "momo_session_open")]
    SessionOpen,
    #[serde(rename = "momo_session_stop")]
    SessionStop,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    Read,
    Collect,
    Write,
}

impl PtcTool {
    pub fn tool(self) -> Tool {
        match self {
            Self::Sessions => Tool::List,
            Self::Compare => Tool::Compare,
            Self::Item => Tool::Item,
            Self::Merge => Tool::Merge,
            Self::SessionOpen => Tool::Open,
            Self::SessionStop => Tool::Stop,
        }
    }
}
impl Step {
    pub fn effect(&self) -> Effect {
        match self.tool {
            PtcTool::Sessions => Effect::Read,
            PtcTool::Compare => Effect::Collect,
            PtcTool::Item if !super::super::text::mutates(Tool::Item, &self.args) => Effect::Read,
            _ => Effect::Write,
        }
    }
}

impl Plan {
    pub fn writes(&self) -> bool {
        self.steps.iter().any(|s| s.effect() == Effect::Write)
    }
}
