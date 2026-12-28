//! Use the desktop's existing numbered session index and its tombstones. Even if the caller
//! resolved a name earlier, a hidden session may not be read or restored under a retained id.
use super::{Ctx, R, no_desktop, service};
use crate::ipc::{Caller, IpcContext};
use crate::server::Fault;
use crate::sessions::ipc;
use serde_json::{Value, json};

pub(super) const CLOSED: &str = "agentClosedChildren";

pub(in crate::pool) fn profile(ctx: &Ctx) -> R<IpcContext> {
    let root = ctx
        .with(|p| p.desktop.as_ref().map(|d| d.profile.clone()))
        .ok_or_else(no_desktop)?;
    Ok(IpcContext {
        caller: Caller {
            key: "agentControl".into(),
            window: None,
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data: Some(root),
    })
}

pub(super) fn prefs(ctx: &Ctx) -> R<String> {
    ctx.with(|pool| {
        pool.desktop.as_ref()?.inputs["prefs"]
            .as_str()
            .map(str::to_owned)
    })
    .ok_or_else(no_desktop)
}

pub(super) fn children(value: Option<&Value>) -> Vec<service::types::ClosedChild> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| serde_json::from_value(r.clone()).ok())
        .collect()
}

pub(super) fn record(ctx: &Ctx, req: &Value) -> R<()> {
    let child = req
        .get("child")
        .map(|v| serde_json::from_value::<service::types::ClosedChild>(v.clone()))
        .transpose()
        .map_err(Fault::internal)?;
    crate::prefs::update(&prefs(ctx)?, CLOSED, |current| {
        let mut rows = if let Some(child) = child {
            let mut rows = children(current);
            rows.retain(|r| r.path != child.path || r.device != child.device);
            rows.push(child);
            rows
        } else {
            children(req.get("rows"))
        };
        rows.drain(..rows.len().saturating_sub(200));
        Some(json!(rows))
    })?;
    // The boards read the list again on this event only (`stores/closed-children.ts`).
    crate::pages::broadcast("prefs:changed", json!({"key": CLOSED}));
    Ok(())
}

#[cfg(test)]
tokio::task_local! {
    /// The catalog's rows, in place of a stock storage that would list them.
    pub(in crate::pool) static LISTED: Box<dyn Fn() -> Value>;
}

pub(super) async fn for_cleanup(ctx: &Ctx) -> R<Value> {
    #[cfg(test)]
    if let Ok(publication) = LISTED.try_with(|rows| rows()) {
        return if publication.is_array() {
            Ok(publication)
        } else {
            cleanup_rows(publication)
        };
    }
    let mut sessions = cleanup_catalog(profile(ctx)?).await?;
    for row in sessions.as_array_mut().ok_or_else(no_desktop)? {
        let path = row["path"].as_str().ok_or_else(no_desktop)?;
        row["tabId"] = ctx.session_owner(path, None)["tabId"].clone();
    }
    Ok(sessions)
}

/// A display list can fall back to a partial or older copy. Both terminal
/// history and workspace cleanup need positive confirmation from every
/// source before concluding that a session no longer exists.
pub(crate) async fn cleanup_catalog(profile: IpcContext) -> R<Value> {
    let payload = json!({"scope":"global","versioned":true});
    let publication = ipc::ipc_sessions_list(profile, vec![payload])
        .await?
        .ok_or_else(no_desktop)?;
    cleanup_rows(publication)
}

fn cleanup_rows(mut publication: Value) -> R<Value> {
    let incomplete = || {
        Fault::new(
            "sessions_incomplete",
            "Cannot verify all stored session folders",
        )
    };
    if !["native", "stock", "live"]
        .iter()
        .all(|key| publication["sources"][*key] == true)
    {
        return Err(incomplete());
    }
    let mut sessions = publication["sessions"].take();
    let rows = sessions.as_array_mut().ok_or_else(incomplete)?;
    if rows.iter().any(|row| {
        row["path"].as_str().is_none_or(str::is_empty)
            || row["cwd"].as_str().is_none_or(str::is_empty)
    }) {
        return Err(incomplete());
    }
    // The versioned IPC preserves its edition even if a tombstone arrived
    // while the read was pending. Recheck visibility.
    rows.retain(|row| {
        !crate::sessions::deleted::has(row["path"].as_str().unwrap_or_default(), None)
    });
    Ok(sessions)
}

pub(super) async fn list(ctx: &Ctx, req: &Value) -> R<Value> {
    #[cfg(test)]
    if let Ok(rows) = LISTED.try_with(|rows| rows()) {
        return Ok(rows);
    }
    let profile = profile(ctx)?;
    let device = req["device"].as_str();
    let for_agents = req["forAgents"] == true;
    let mut sources = None;
    let mut list = if for_agents {
        ipc::peer::agent_sessions(profile.clone(), device, None).await?
    } else {
        let lookup = req["includeSources"] == true;
        let payload = json!({"scope":"global","device":device,"versioned":lookup});
        let mut answer = ipc::ipc_sessions_list(profile.clone(), vec![payload])
            .await?
            .ok_or_else(no_desktop)?;
        if lookup {
            // A numbered publication retains the readiness of each source. Like the
            // unversioned list, recheck local deletions made while the read was pending.
            sources = answer.get("sources").cloned();
            answer = answer["sessions"].take();
            if device.is_none() {
                crate::sessions::deleted::retain_visible(
                    answer.as_array_mut().ok_or_else(no_desktop)?,
                    |row| row["path"].as_str(),
                );
            }
        }
        answer
    };
    let snippets = if let Some(query) = req["query"].as_str() {
        let hits = ipc::peer::agent_sessions(profile, device, Some(query)).await?;
        hits.as_array()
            .into_iter()
            .flatten()
            .filter_map(|hit| Some((hit["path"].as_str()?.to_owned(), hit["snippet"].clone())))
            .collect()
    } else {
        std::collections::HashMap::new()
    };
    let paths = if !for_agents && device.is_none() {
        ipc::peer::hidden_paths(&prefs(ctx)?)?
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
    } else {
        Default::default()
    };
    for row in list.as_array_mut().ok_or_else(no_desktop)? {
        let Some(path) = row["path"].as_str() else {
            return Err(no_desktop());
        };
        let hidden = row["agentHidden"] == true || paths.contains(path);
        let owner = ctx.session_owner(path, device);
        let snippet = snippets.get(path).cloned();
        row["hidden"] = json!(hidden);
        row["tabId"] = owner["tabId"].clone();
        if !hidden && let Some(hit) = snippet {
            row["snippet"] = hit;
        }
    }
    if let Some(sources) = sources {
        Ok(json!({"sessions": list, "sources": sources}))
    } else {
        Ok(list)
    }
}

pub(super) async fn visible(ctx: &Ctx, path: &str) -> R<Value> {
    // The owner's agent list checks hidden provider ids and provisional journal aliases, too.
    // A registered bot Home appears there for discovery only.
    let native = path.starts_with("momo-journal:");
    let rows = list(ctx, &json!({"forAgents":native})).await?;
    rows.as_array()
        .into_iter()
        .flatten()
        .find(|r| {
            r["path"] == path && r["hidden"] == false && !(native && r["botChatId"].is_string())
        })
        .cloned()
        .ok_or_else(|| Fault::new("session_not_found", "No visible session for this caller."))
}

pub(super) async fn messages(ctx: &Ctx, session: &Value) -> R<Value> {
    let path = session["path"].as_str().ok_or_else(no_desktop)?;
    visible(ctx, path).await?;
    ipc::ipc_sessions_messages(profile(ctx)?, vec![json!({"sessionPath":path})])
        .await?
        .ok_or_else(no_desktop)
}
