//! Resolve the family only from host-owned tabs. A page supplies no bot or worker ids.
use super::state::{Ctx, Entry, Pool};
use crate::stats::bot::{Event, Ledger, Owner};
use serde_json::Value;

fn owner(entry: &Entry) -> Owner {
    let file = entry.session_file.as_deref().unwrap_or(&entry.tab_id);
    // A mirrored worker belongs to the local opener. Keep its key distinct
    // from a local file with the same name, even across reconnects.
    let session = entry.device.as_ref().map_or_else(
        || file.to_owned(),
        |device| format!("peer:{device}\n{file}"),
    );
    Owner {
        tab: entry.tab_id.clone(),
        session,
        bot: entry.bot_chat_id.clone().filter(|_| entry.device.is_none()),
        parents: vec![],
        parent_bot: None,
    }
}

/// The tab has left the pool, so its lane can no longer deliver a terminal frame.
pub(super) fn detached(pool: &Pool, entry: &Entry) {
    if let Some(ledger) = &pool.bot_usage {
        ledger.record(owner(entry), Event::End);
    }
}

fn target<'a>(pool: &'a mut Pool, tab: &str) -> Option<(&'a Ledger, Owner)> {
    let profile = &pool.desktop.as_ref()?.profile;
    let entry = pool.entry(tab)?;
    if entry.hosted_view || (entry.device.is_some() && !Pool::is_worker(entry)) {
        return None;
    }
    let mut owner = owner(entry);
    let mut child = entry;
    while let Some(parent) =
        super::desktop_control::opener(pool, child).and_then(|id| pool.entry(id))
    {
        if parent.device.is_some() || owner.parents.len() >= pool.entries.len() {
            break;
        }
        owner.parents.push(
            parent
                .session_file
                .clone()
                .unwrap_or_else(|| parent.tab_id.clone()),
        );
        if let Some(id) = &parent.bot_chat_id {
            owner.parent_bot = Some(id.clone());
            break;
        }
        child = parent;
    }
    if owner.parents.is_empty()
        && entry.opened_by_device.is_none()
        && let Some(path) = &entry.opened_by_session
    {
        owner.parents.push(path.clone());
    }
    Some((
        pool.bot_usage
            .get_or_insert_with(|| Ledger::open(profile.clone())),
        owner,
    ))
}

pub(super) fn record(ctx: &Ctx, tab: &str, event: Event) {
    ctx.with(|pool| {
        if let Some((ledger, owner)) = target(pool, tab) {
            ledger.record(owner, event);
        }
    })
}

pub(super) fn frame(ctx: &Ctx, tab: &str, frame: &Value) {
    match frame["type"].as_str() {
        Some("agent_start") => record(ctx, tab, Event::Start),
        Some("agent_end") if frame["isTerminal"] != false => record(ctx, tab, Event::End),
        // Adapters emit billing deltas separately, including costs arriving after a tool.
        Some("message_end")
            if frame["message"]["usage"].is_object()
                && ctx.with(|pool| {
                    pool.entry(tab).is_some_and(|e| {
                        e.device.is_some()
                            || e.backend
                                .is_none_or(|b| b.kind() == crate::agent::BackendKind::Omp)
                    })
                })
                && let Some(event) = Event::message(&frame["message"]) =>
        {
            record(ctx, tab, event)
        }
        _ => {}
    }
}

pub(crate) async fn bot_usage(win: i64, tab: String) -> Option<Value> {
    let reply = super::on_pool(None, move |ctx| {
        Box::pin(async move {
            ctx?.with(|pool| {
                pool.entry(&tab)
                    .filter(|e| e.device.is_none() && e.shown_in(win))?;
                let (ledger, owner) = target(pool, &tab)?;
                Some(ledger.read(owner))
            })
        })
    })
    .await
    .ok()??;
    reply.await.ok()
}
