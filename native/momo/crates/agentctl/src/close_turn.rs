//! The turn a pool closes a tab after (`pool` in `momo-core` reads it from main; the agent-control service checks a
//! stop against it).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HostCloseTurn {
    pub omp: String,
    pub turn: u64,
}

impl HostCloseTurn {
    pub fn valid(&self) -> bool {
        !self.omp.is_empty() && self.turn < (1 << 53)
    }

    pub fn from_payload(payload: &Value) -> Option<Self> {
        let value = payload.get("hostTurn")?;
        value.as_object()?;
        Self::deserialize(value).ok().filter(Self::valid)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AutoCloseTurn {
    pub pool: u64,
    pub entry: u64,
    pub turn: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<HostCloseTurn>,
}

impl AutoCloseTurn {
    pub fn parse(value: &Value) -> Option<Self> {
        value.as_object()?;
        if let Some(host) = value.get("host") {
            host.as_object()?;
        }
        Self::deserialize(value)
            .ok()
            .filter(|fence| fence.host.as_ref().is_none_or(HostCloseTurn::valid))
    }
}
