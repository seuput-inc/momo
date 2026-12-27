use super::super::ToolOutcome;
use super::{budget::*, evaluate::selected, plan::*};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(in crate::agentctl::service) enum OpStatus {
    Succeeded,
    Declined,
    Queued,
    Failed,
    Skipped,
    Unknown,
    CommittedWithWarning,
}

pub(super) struct ControlData(pub Value);
pub(super) struct ExecutionOutcome {
    pub public: ToolOutcome,
    pub data: Option<ControlData>,
    pub status: OpStatus,
}
pub(super) struct Op {
    pub id: String,
    pub status: OpStatus,
    pub data: Option<ControlData>,
    pub code: Option<&'static str>,
    pub write: bool,
}
impl Op {
    pub fn stopped(step: &Step, code: &'static str) -> Self {
        let skipped = matches!(code, "condition" | "dependency" | "writes_stopped");
        Self {
            id: step.id.clone(),
            status: if skipped {
                OpStatus::Skipped
            } else {
                OpStatus::Failed
            },
            data: None,
            code: Some(code),
            write: step.effect() == Effect::Write,
        }
    }
    pub fn from_child(step: &Step, out: ExecutionOutcome) -> Self {
        let code = match out.status {
            OpStatus::Succeeded if out.public.is_error => Some("partial_failure"),
            OpStatus::Failed => Some("tool_failed"),
            OpStatus::Unknown => Some("unknown"),
            OpStatus::Declined => Some("declined"),
            OpStatus::CommittedWithWarning => Some("committed_with_warning"),
            _ => None,
        };
        let data = out.data.or_else(|| {
            if out.status != OpStatus::Failed {
                return None;
            }
            let value = match step.tool {
                PtcTool::Merge => json!({"status":"failed","merged":false,"sha":null}),
                PtcTool::SessionOpen => {
                    json!({"status":"failed","session":null,"tabId":null,"queued":false})
                }
                PtcTool::SessionStop => {
                    json!({"status":"failed","stopped":false,"closed":false,"deleted":false})
                }
                _ => return None,
            };
            Some(ControlData(value))
        });
        Self {
            id: step.id.clone(),
            status: out.status,
            data,
            code,
            write: step.effect() == Effect::Write,
        }
    }
    pub fn failed(&self) -> bool {
        self.code
            .is_some_and(|c| !matches!(c, "condition" | "dependency"))
    }
    fn retryable(&self) -> bool {
        // These failures occur before the requested effect. The caller must
        // submit a fresh plan with only these steps, never the original batch.
        self.status == OpStatus::Failed
            && matches!(
                self.code,
                Some("item_blocked" | "timeout" | "state_unavailable")
            )
    }
    fn summary(&self, show_details: bool) -> Value {
        let mut row = json!({"id":self.id,"status":self.status});
        if let Some(code) = self.code {
            row["code"] = json!(code)
        }
        if self.write {
            let value = self
                .data
                .as_ref()
                .map(|data| &data.0)
                .unwrap_or(&Value::Null);
            let effect = match self.status {
                OpStatus::Unknown => "unknown",
                OpStatus::Queued => "queued",
                OpStatus::Succeeded | OpStatus::CommittedWithWarning if value["merged"] == true => {
                    if show_details
                        && let Some(sha) = value["sha"].as_str().filter(|s| {
                            !s.is_empty()
                                && s.len() <= 64
                                && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    {
                        row["sha"] = json!(sha);
                    }
                    "merged"
                }
                OpStatus::Succeeded | OpStatus::CommittedWithWarning => value["status"]
                    .as_str()
                    .filter(|s| matches!(*s, "opened" | "held" | "stopped" | "closed" | "deleted"))
                    .unwrap_or("updated"),
                _ => "none",
            };
            row["effect"] = json!(effect);
        }
        row
    }
    fn committed(&self) -> bool {
        self.write
            && !self.data.as_ref().is_some_and(|d| d.0["status"] == "held")
            && matches!(
                self.status,
                OpStatus::Succeeded | OpStatus::CommittedWithWarning
            )
    }
}

pub(super) fn rejected(code: &str) -> ToolOutcome {
    ToolOutcome {
        text: json!({"status":"failed","code":code,"ops":[],"completedWrites":[],"retryable":[],"selected":{},"truncated":false}).to_string(),
        is_error: true,
    }
}

// Count escaped bytes as well as UTF-8. The receipt has its own 8 KiB
// limit including keys, quotes and operation summaries.
fn prefix(text: &str, mut bytes: usize) -> &str {
    for (i, c) in text.char_indices() {
        let n = match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
            '\0'..='\x1f' => 6,
            _ => c.len_utf8(),
        };
        if n > bytes {
            return &text[..i];
        }
        bytes -= n;
    }
    text
}

fn same_session_ids(ids: &Value, sessions: &Value) -> bool {
    let (Some(ids), Some(rows)) = (ids.as_array(), sessions.as_array()) else {
        return false;
    };
    ids.len() == rows.len()
        && ids
            .iter()
            .zip(rows)
            .all(|(id, row)| id.is_string() && row.get("id") == Some(id))
}

pub(super) fn finish(
    plan: &Plan,
    ops: &[Op],
    budget: &ExecutionBudget,
    error: Option<&str>,
) -> ToolOutcome {
    let mut failed = error.is_some() || ops.iter().any(Op::failed);
    let mut result = json!({
        "status":"ok",
        "truncated":false,
        "ops":ops.iter().map(|op|op.summary(error.is_none())).collect::<Vec<_>>(),
        "completedWrites":ops.iter().filter(|op|op.committed()).map(|op|&op.id).collect::<Vec<_>>(),
        "retryable":ops.iter().filter(|op|op.retryable()).map(|op|&op.id).collect::<Vec<_>>(),
        "selected":{}
    });
    if let Some(code) = error {
        result["code"] = json!(code)
    } else {
        // Never construct a huge result just to truncate it. Add only complete
        // fields that fit, keeping every operation and write receipt intact.
        let mut remaining = OUTPUT.saturating_sub(size(&result) + 128);
        let mut add = |path: &str, value: &Value| {
            if result["selected"].get(path).is_some() {
                return true;
            }
            let n = size(value) + size(&json!(path)) + 2;
            if n <= remaining {
                result["selected"][path] = value.clone();
                remaining -= n;
                true
            } else {
                result["truncated"] = json!(true);
                let (id, _) = path.split_once('/').unwrap_or((path, ""));
                // A selected skill body can exceed the receipt by itself. Return
                // its UTF-8 prefix under the same budget as an MCP text result.
                if plan.steps.iter().any(|s| {
                    s.id == id
                        && (s.tool == PtcTool::Mcp
                            || (s.tool == PtcTool::Skill && path.ends_with("/content")))
                }) && let Some(text) = value.as_str().or_else(|| value["output"].as_str())
                    && let Some(room) = remaining.checked_sub(n - size(&json!(text)) + 2)
                {
                    let clipped = prefix(text, room);
                    result["selected"][path] = if value.is_string() {
                        json!(clipped)
                    } else {
                        json!({"output":clipped})
                    };
                    remaining = room - (size(&json!(clipped)) - 2);
                }
                false
            }
        };
        let mut issue = None;
        if let Some(selection) = &plan.select {
            let mut fields = Vec::with_capacity(selection.len());
            for path in selection {
                match selected(ops, path, budget) {
                    Ok(v) => fields.push((path.as_str(), v)),
                    Err("dependency") => {}
                    Err(code) => issue = Some(code),
                }
            }
            // Compact only the final receipt. Dependencies and visibility checks
            // use the complete projections. Keep ids if the rows do not fit.
            for &(path, value) in &fields {
                if let Some(step) = path.strip_suffix("/ids")
                    && let Some(&(key, rows)) = fields
                        .iter()
                        .find(|(k, _)| k.strip_suffix("/sessions") == Some(step))
                    && same_session_ids(value, rows)
                    && add(key, rows)
                {
                    continue;
                }
                add(path, value);
            }
        } else {
            for op in ops {
                if let Some(data) = &op.data {
                    add(&op.id, &data.0);
                }
            }
        }
        if let Some(code) = issue {
            failed = true;
            result["code"] = json!(code)
        }
    }
    if failed {
        let progress = ops.iter().any(|op| {
            matches!(
                op.status,
                OpStatus::Succeeded | OpStatus::Queued | OpStatus::CommittedWithWarning
            )
        });
        result["status"] = json!(if progress { "partial" } else { "failed" });
    }
    let text = result.to_string();
    debug_assert!(text.len() <= OUTPUT);
    ToolOutcome {
        text,
        is_error: failed,
    }
}
