//! A wait belongs to one revision of one bot item. Generation zero means no worker yet.
use crate::agentctl::journal::items::ItemRecord;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowUp {
    pub bot: String,
    pub item: String,
    pub generation: u64,
    pub version: u32,
}

impl FollowUp {
    pub(crate) fn bind(item: &ItemRecord) -> Self {
        Self {
            bot: item.bot.clone(),
            item: item.id.clone(),
            generation: item.work.as_ref().map_or(0, |work| work.generation),
            version: item.version,
        }
    }

    pub(crate) fn current(&self, item: &ItemRecord, session: &str, now: f64) -> bool {
        item.session == session
            && item.status == "waiting"
            && !item.snoozed(now)
            && !item.work.as_ref().is_some_and(|work| work.revoked)
            && *self == Self::bind(item)
    }

    pub(super) fn valid(draft: &Value) -> bool {
        let Some(value) = draft["routine"].get("followUp") else {
            return true;
        };
        let Ok(link) = serde_json::from_value::<Self>(value.clone()) else {
            return false;
        };
        !link.bot.trim().is_empty()
            && !link.item.trim().is_empty()
            && link.generation <= 9_007_199_254_740_991
            && draft["routine"]["kind"] == "normal"
            && draft["wakeSession"]
                .as_str()
                .is_some_and(|path| !path.trim().is_empty())
            && draft["device"].is_null()
            && draft["precheck"].is_null()
            && draft["resultsTo"].is_null()
            && match draft["frequency"]["kind"].as_str() {
                Some("once") => true,
                Some("event") => {
                    let event = &draft["frequency"]["event"];
                    !matches!(
                        event["source"].as_str(),
                        Some("slack" | "linear" | "google" | "telegram" | "discord")
                    ) && event.get("ask").is_none()
                }
                _ => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn item_revision_generation_resolution_and_snooze_are_checked_at_delivery() {
        let mut row = ItemRecord {
            id: "i".into(),
            bot: "b".into(),
            session: "/chat".into(),
            status: "waiting".into(),
            work: Some(
                serde_json::from_value(
                    serde_json::json!({"generation":1,"requestedBy":"owner","effectKey":"key"}),
                )
                .unwrap(),
            ),
            ..Default::default()
        };
        let link = FollowUp::bind(&row);
        assert!(link.current(&row, "/chat", 0.));
        for status in ["done", "canceled", "working", "needs_you"] {
            row.status = status.into();
            assert!(!link.current(&row, "/chat", 0.));
        }
        row.status = "waiting".into();
        row.snoozed_until = Some("1970-01-01T00:00:01Z".into());
        assert!(!link.current(&row, "/chat", 999.));
        assert!(link.current(&row, "/chat", 1000.));
        row.work.as_mut().unwrap().generation += 1;
        assert!(!link.current(&row, "/chat", 1000.));
        row.work.as_mut().unwrap().generation -= 1;
        row.version += 1;
        assert!(!link.current(&row, "/chat", 1000.));
    }
}
