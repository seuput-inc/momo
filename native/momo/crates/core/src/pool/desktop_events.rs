//! Consumers of the ordered lane stream on the shell-owned desktop.
use super::state::{Ctx, R};
use crate::server::Fault;
use serde_json::{Value, json};

// The stock event filter also determines which frames enter the page batch.
pub(super) const AGENT_EVENTS: &[&str] = &[
    "agent_start",
    "agent_end",
    "turn_start",
    "turn_end",
    "message_start",
    "message_update",
    "message_end",
    "tool_execution_start",
    "tool_execution_update",
    "tool_execution_end",
    "auto_compaction_start",
    "auto_compaction_end",
    "manual_compaction_start",
    "manual_compaction_end",
    "auto_retry_start",
    "auto_retry_end",
    "retry_fallback_applied",
    "retry_fallback_succeeded",
    "model_changed",
    "ttsr_triggered",
    "todo_reminder",
    "todo_auto_clear",
    "irc_message",
    "notice",
    "thinking_level_changed",
    "goal_updated",
    "goal_time_limit_reached",
    "next_prompt_update",
    "next_prompt_config",
    "checkout_peers",
    "queue_update",
    "token_rate",
    "model_request",
    "read_group_metadata",
];

/// Only the pool may connect a UI answer to a process. Neither the tab id nor
/// the request id supplied by a window is a grant to write to the active tab.
pub(super) fn answer_target(
    ctx: &Ctx,
    tab: &str,
    frame: &Value,
) -> R<(crate::sidecar::LocalLane, u64)> {
    ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        let id = frame["id"].as_str()?.to_owned();
        if pool.request_owners.get(&id) != Some(&entry.seq) {
            return None;
        }
        let (owner, spawn) = pool.request_bodies.get(&id)?.source.as_ref()?;
        if entry.page.lane.as_ref() != Some(owner) {
            return None;
        }
        Some((entry.local_lane.clone()?, *spawn))
    })
    .ok_or_else(|| Fault::new("request_closed", "The answering session is gone"))
}

/// The same hub job that batches page frames delivers the local callbacks.
/// Never put a blocking question or a ready receipt on a lossy event tap.
pub(super) fn frame(ctx: &Ctx, tab: &str, lane: &str, data: &Value, frame: &Value) {
    if frame["type"] == "session_info_update" {
        crate::hub::desktop::sessions_changed();
    }
    if frame["type"] == "session_settled" {
        super::peer::emit(tab, "sessionSettled", frame);
    }
    match frame["type"].as_str() {
        Some("host_tool_call") => super::desktop_control::host_call(ctx, tab, lane, data, frame),
        // Stock assigns the cancel frame its own id. Only targetId names the call.
        Some("host_tool_cancel")
            if let Some(id) = frame["targetId"].as_str()
                && ctx.with(|p| {
                    p.entry(tab)
                        .is_some_and(|e| e.page.lane.as_deref() == Some(lane))
                }) =>
        {
            super::peer::away::cancel(tab, Some(id))
        }
        Some(
            "extension_ui_request"
            | "prompt_result"
            | "session_settled"
            | "session_info_update"
            | "model_catalog_update",
        ) => {
            let (ctx, tab, lane, frame) =
                (ctx.clone(), tab.to_owned(), lane.to_owned(), frame.clone());
            let spawn = data["laneSpawn"].as_u64();
            super::spawn(async move {
                if let Err(error) = feed_frame(&ctx, &tab, &lane, spawn, frame).await {
                    eprintln!("momo-core: desktop frame: {}", error.message);
                }
            });
        }
        _ => {}
    }
}

async fn feed_frame(ctx: &Ctx, tab: &str, lane: &str, spawn: Option<u64>, frame: Value) -> R<()> {
    if !ctx.with(|pool| {
        pool.entry(tab)
            .is_some_and(|entry| entry.page.lane.as_deref() == Some(lane))
    }) {
        return Ok(());
    }
    match frame["type"].as_str() {
        // The bridge posts the final list here if discovery outlasted get_available_models.
        Some("model_catalog_update") if frame["refreshPending"] != true => {
            if let Some(source) = ctx.with(|pool| super::model_catalog::source(pool.entry(tab)?)) {
                super::model_catalog::save(ctx, tab, &source, &frame["models"]).await;
            }
        }
        Some("extension_ui_request") => {
            let kinds = crate::remote::devices::tabs::kinds_of(&frame);
            let payload = json!({"request":frame,"kinds":kinds,"laneSpawn":spawn});
            ctx.feed(tab, "extensionUi", &payload, false).await?;
            // The pool releases ask/form to device views only after bot routing.
            if !matches!(frame["method"].as_str(), Some("ask" | "form")) {
                super::peer::emit(tab, "extensionUi", &frame);
            }
        }
        Some("prompt_result") => {
            if frame["agentInvoked"] == false && frame["id"].is_string() {
                ctx.feed(tab, "promptNoAgent", &frame, false).await?;
            }
            if let Some(settled) = frame["sessionSettled"].as_bool() {
                ctx.feed(
                    tab,
                    "settle",
                    &json!({"settled":settled,"frame":"prompt_result"}),
                    false,
                )
                .await?;
            }
        }
        Some("session_settled") => {
            ctx.feed(tab, "settle", &json!({"settled":true}), false)
                .await?
        }
        Some("session_info_update") => ctx.feed(tab, "sessionInfoUpdate", &frame, false).await?,
        _ => {}
    }
    Ok(())
}

#[tokio::test]
async fn a_late_catalog_is_saved_only_for_the_answering_omp_lane() {
    let (profile, ctx) = super::desktop_resume::test_desktop();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let account = registry
        .add_omp(crate::accounts::AddOmpRequest {
            label: "work".into(),
            mode: crate::accounts::OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let lane = "late-catalog";
    let _requests = crate::sidecar::register_test_command_lane(lane);
    ctx.name_lane("held", Some(lane.into()));
    ctx.with(|pool| {
        pool.accounts_override = Some(registry.clone());
        let entry = pool.entry_mut("held").unwrap();
        entry.backend = Some(crate::agent::BackendId::Omp);
        entry.account_id = Some(account.id.clone());
    });
    let frame = |pending| {
        json!({
            "type": "model_catalog_update", "refreshPending": pending,
            "models": [{"id":"just-released","provider":"google"}]
        })
    };
    let saved = || registry.get_account(&account.id).unwrap().cached_models;
    let before = saved();
    feed_frame(&ctx, "held", "old", None, frame(false))
        .await
        .unwrap();
    feed_frame(&ctx, "held", lane, None, frame(true))
        .await
        .unwrap();
    assert_eq!(saved(), before);
    feed_frame(&ctx, "held", lane, None, frame(false))
        .await
        .unwrap();
    assert_eq!(saved()[0].id, "just-released");
    crate::sidecar::unregister_test_lane(lane);
}

#[test]
fn agent_events_preserve_the_desktop_contract() {
    assert_eq!(
        AGENT_EVENTS,
        &[
            "agent_start",
            "agent_end",
            "turn_start",
            "turn_end",
            "message_start",
            "message_update",
            "message_end",
            "tool_execution_start",
            "tool_execution_update",
            "tool_execution_end",
            "auto_compaction_start",
            "auto_compaction_end",
            "manual_compaction_start",
            "manual_compaction_end",
            "auto_retry_start",
            "auto_retry_end",
            "retry_fallback_applied",
            "retry_fallback_succeeded",
            "model_changed",
            "ttsr_triggered",
            "todo_reminder",
            "todo_auto_clear",
            "irc_message",
            "notice",
            "thinking_level_changed",
            "goal_updated",
            "goal_time_limit_reached",
            "next_prompt_update",
            "next_prompt_config",
            "checkout_peers",
            "queue_update",
            "token_rate",
            "model_request",
            "read_group_metadata"
        ]
    );
}
