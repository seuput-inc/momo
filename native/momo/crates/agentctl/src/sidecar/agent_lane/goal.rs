use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GoalStatus {
    Active,
    Paused,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
        }
    }
}

#[derive(Debug, Clone)]
pub struct NativeGoal {
    pub objective: String,
    pub status: GoalStatus,
    pub token_budget: Option<u64>,
}

impl NativeGoal {
    pub fn state_json(&self) -> Value {
        let mut out = json!({
            "enabled": true,
            "objective": self.objective,
            "status": self.status.as_str(),
        });
        if let Some(budget) = self.token_budget {
            out["tokenBudget"] = json!(budget);
        }
        out
    }

    pub fn updated_frame(&self) -> Value {
        json!({
            "type": "goal_updated",
            "goal": {
                "objective": self.objective,
                "status": self.status.as_str(),
            },
        })
    }
}

pub fn dropped_goal_frame() -> Value {
    json!({
        "type": "goal_updated",
        "goal": { "status": "dropped" },
    })
}
