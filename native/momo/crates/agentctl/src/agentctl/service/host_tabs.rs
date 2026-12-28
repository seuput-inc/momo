//! Project the pool's window rows and the live host observations from the same read into control tabs.
//! Main filters sign-in requests before crossing this boundary and verifies a native conversation's owner.

use std::collections::HashSet;

use serde::{Deserialize, Deserializer};

use super::super::types::{
    ControlAsk, ControlTab, FileEdits, ScheduledRetry, StartWait, TabStatus,
};
use super::Hosted;
use crate::agent::types::ResumeHandle;

/// Fields of ControlTabInfo that need interpretation. Serde reads the common pool/control fields
/// (status, session, worktree, former ids, etc.) directly into the same typed ControlTab.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PoolRow {
    #[serde(flatten)]
    tab: ControlTab,
    title: Option<String>,
    #[serde(default)]
    checkout_peers: Option<Vec<String>>,
    facts: Option<Facts>,
    // Like facts.runningSince, read scheduledRetry.at outside flatten. With the CLI's
    // serde_json/arbitrary_precision, flatten buffers even a timestamp ending in .0 as a map.
    scheduled_retry: Option<ScheduledRetry>,
    message: Option<String>,
    code: Option<String>,
    #[serde(default)]
    needs_account: bool,
    #[serde(default)]
    has_draft: bool,
    #[serde(default)]
    agent_opened: bool,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    viewer_count: usize,
    #[serde(default)]
    queued: bool,
    #[serde(default)]
    slow: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Facts {
    #[serde(default)]
    busy: bool,
    running_since: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observed {
    row: PoolRow,
    window: String,
    // The desktop snapshots this alongside the verified lane, outside
    // the window's row. Older producers carried it in the row itself.
    session_generation: Option<u64>,
    opener: Option<String>,
    #[serde(default)]
    peers: Vec<String>,
    #[serde(default)]
    parent_known: bool,
    #[serde(default)]
    prompted: bool,
    #[serde(default)]
    asks: Vec<ControlAsk>,
    device_name: Option<String>,
    native_handle: Option<ResumeHandle>,
    web_edits: Option<FileEdits>,
    #[serde(default)]
    session_held: bool,
    #[serde(default)]
    viewing: bool,
    #[serde(default)]
    reconnecting: bool,
    lane_tab: Option<String>,
    process_tag: Option<String>,
    omp_pid: Option<u32>,
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty())
}

impl Observed {
    fn hosted(self) -> Hosted {
        let row = self.row;
        let mut tab = row.tab;
        tab.task = nonempty(tab.task);
        tab.title = nonempty(row.title).unwrap_or_else(|| tab.task.clone().unwrap_or_default());
        tab.device = nonempty(tab.device);
        let local = tab.device.is_none();
        tab.device_name = self.device_name.filter(|_| !local);
        tab.bot_chat_id = nonempty(tab.bot_chat_id);
        tab.opened_by_session = nonempty(tab.opened_by_session);
        tab.cut_off = nonempty(tab.cut_off);
        tab.session_path = nonempty(tab.session_path);
        tab.asks = self.asks;
        tab.busy = row.facts.as_ref().is_some_and(|facts| facts.busy);
        tab.busy_since = row.facts.and_then(|facts| facts.running_since);
        tab.scheduled_retry = row.scheduled_retry;
        // A paired start can carry just a code. A missing message must not lose the cause.
        tab.failure = if matches!(tab.status, TabStatus::Error | TabStatus::Exited) {
            match row.code.as_deref() {
                Some("needs_auth") => Some(super::super::text::SIGN_IN.into()),
                Some("needs_account") => Some(super::super::text::NEEDS_ACCOUNT.into()),
                _ if row.needs_account => Some(super::super::text::NEEDS_ACCOUNT.into()),
                _ => nonempty(row.message).or_else(|| nonempty(row.code)),
            }
        } else {
            None
        };
        tab.start_wait = match (tab.status, row.queued, row.slow) {
            (TabStatus::Starting, true, _) => Some(StartWait::Queued),
            (TabStatus::Starting, _, true) => Some(StartWait::Slow),
            _ => None,
        };
        tab.session_held = self.session_held;
        tab.reconnecting = !local && self.reconnecting;
        tab.viewing = self.viewing;
        tab.session_generation = self.session_generation.or(tab.session_generation);
        tab.lane_tab = nonempty(self.lane_tab).filter(|_| local && !self.viewing);
        tab.process_tag = nonempty(self.process_tag);
        tab.omp_pid = self.omp_pid.filter(|_| tab.process_tag.is_some());
        tab.native_handle = self.native_handle;
        tab.web_edits = self.web_edits;
        tab.looked = row.active || row.visible || row.viewer_count > 0;
        tab.drafting = row.has_draft;
        tab.user_touched = self.prompted || row.has_draft;
        // A handoff or a reopen can set an opener on a person's own session.
        // Only the pool's original creation flag survives as proof of a worker.
        tab.agent_worker = row.agent_opened;
        tab.auto_closable = tab.agent_worker && self.opener.is_some();
        tab.restored = tab.auto_closable && !self.parent_known;
        Hosted {
            tab,
            window: self.window,
            opener: self.opener,
            peers: row.checkout_peers.unwrap_or(self.peers),
        }
    }
}

#[test]
fn the_pool_owns_the_generation_and_legacy_rows_keep_theirs() {
    use serde_json::json;
    let row = json!({"tabId":"t","status":"ready","cwd":"/work","sessionGeneration":4});
    for (extra, expected) in [(json!({}), 4), (json!({"sessionGeneration":7}), 7)] {
        let mut data = extra;
        data["row"] = row.clone();
        data["window"] = json!("6");
        let tab = serde_json::from_value::<Observed>(data)
            .unwrap()
            .hosted()
            .tab;
        assert_eq!(tab.session_generation, Some(expected));
        assert!(
            serde_json::to_value(&tab)
                .unwrap()
                .get("sessionGeneration")
                .is_none()
        );
    }
}

/// A viewer in another window can list the same tab again. Its first row supplies all facts,
/// including the window used for caller-first ordering and its pending asks.
pub(super) fn observed<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<Hosted>>, D::Error> {
    let mut seen = HashSet::new();
    Ok(
        Option::<Vec<Observed>>::deserialize(deserializer)?.map(|rows| {
            rows.into_iter()
                .filter(|row| seen.insert(row.row.tab.tab_id.clone()))
                .map(Observed::hosted)
                .collect()
        }),
    )
}
