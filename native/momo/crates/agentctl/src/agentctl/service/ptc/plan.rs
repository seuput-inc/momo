//! Only the plan and optional cell are deserializable. No caller, permissions or budgets on the wire.
use super::super::types::Tool;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    pub kernel: Option<super::program::Program>,
    #[serde(default)]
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
    #[serde(rename = "momo_find")]
    Find,
    #[serde(rename = "momo_skill")]
    Skill,
    #[serde(rename = "momo_recall")]
    Recall,
    #[serde(rename = "momo_memory")]
    Memory,
    #[serde(rename = "momo_home_search")]
    HomeSearch,
    #[serde(rename = "momo_home_read")]
    HomeRead,
    #[serde(rename = "momo_home_links")]
    HomeLinks,
    #[serde(rename = "mcp")]
    Mcp,
    #[serde(other)]
    Forbidden,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Effect {
    Read,
    Collect,
    Write,
}

impl PtcTool {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sessions => Tool::List,
            Self::Compare => Tool::Compare,
            Self::Item => Tool::Item,
            Self::Merge => Tool::Merge,
            Self::SessionOpen => Tool::Open,
            Self::SessionStop => Tool::Stop,
            Self::Skill => Tool::Skill,
            Self::Memory => Tool::Memory,
            Self::Recall => Tool::Recall,
            Self::HomeSearch => Tool::HomeSearch,
            Self::HomeRead => Tool::HomeRead,
            Self::HomeLinks => Tool::HomeLinks,
            Self::Find => Tool::Find,
            Self::Mcp => return "mcp",
            Self::Forbidden => unreachable!("preflight rejects tools outside the plan"),
        }
        .name()
    }
}
impl Step {
    pub fn uses_home(&self) -> bool {
        matches!(
            self.tool,
            PtcTool::HomeSearch | PtcTool::HomeRead | PtcTool::HomeLinks
        ) || self.tool == PtcTool::Recall && self.args["include_home"] == true
            || self.tool == PtcTool::Skill && self.args["scope"] == "home"
    }

    pub fn uses_mcp(&self) -> bool {
        self.tool == PtcTool::Mcp
            || self.tool == PtcTool::Find
                && self.args["kinds"].as_array().is_none_or(|kinds| {
                    kinds
                        .iter()
                        .any(|k| !matches!(k.as_str(), Some("skill" | "tool")))
                })
    }

    pub fn effect(&self) -> Effect {
        match self.tool {
            PtcTool::Sessions
            | PtcTool::Find
            | PtcTool::Recall
            | PtcTool::Memory
            | PtcTool::HomeSearch
            | PtcTool::HomeRead
            | PtcTool::HomeLinks
            | PtcTool::Mcp => Effect::Read,
            PtcTool::Skill if self.args["action"] != "record_outcome" => Effect::Read,
            PtcTool::Compare => Effect::Collect,
            PtcTool::Item if !super::super::text::mutates(Tool::Item, &self.args) => Effect::Read,
            _ => Effect::Write,
        }
    }
}

impl Plan {
    pub fn uses_home(&self) -> bool {
        self.steps.iter().any(Step::uses_home)
    }

    pub fn writes(&self) -> bool {
        self.steps.iter().any(|s| s.effect() == Effect::Write)
    }
}
