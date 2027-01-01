//! Local preview metadata only. A tab is never promoted to Home by inference.
//! The transcript store must still authorize and capture each conversation.
use super::*;
use crate::agentctl::{
    journal::bots::BotRecord,
    runtime::same_bot_cwd,
    service::{host::HostState, types::TabStatus},
};
use crate::sessions::ownership::{self, ChatSummary, HomeReason};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Chat {
    open: bool,
    provider: Option<&'static str>,
    unavailable: bool,
}

fn current<'a>(bot: &'a BotRecord, mut path: &'a str) -> Option<&'a str> {
    let mut seen = BTreeSet::new();
    while let Some(next) = bot.superseded_sessions.get(path) {
        if !seen.insert(path) {
            return None;
        }
        path = next;
    }
    if path.trim().is_empty() {
        return None;
    }
    if bot.is_home(path) {
        bot.home.as_deref()
    } else {
        Some(path)
    }
}

// Keep the session store's classification separate from the local tab
// decorations. Use the same projection before and after capture.
// Conversation references never leave this computer through the preview.
fn review<'a>(
    bot: &BotRecord,
    home: Option<&'a str>,
    rooms: impl IntoIterator<Item = &'a str>,
    other: impl IntoIterator<Item = &'a str>,
    home_reason: Option<&str>,
    details: &BTreeMap<&str, Chat>,
    issues: &mut Vec<String>,
) -> Value {
    let mut seen = BTreeSet::new();
    let mut list = Vec::new();
    let mut reasons = BTreeSet::new();
    let mut reason = match (home, home_reason) {
        (None, Some("notSet")) if bot.home.is_none() && bot.home_handle.is_none() => Some("notSet"),
        (Some(_), None) => None,
        _ => Some("unverified"),
    };
    for (kind, path) in home
        .into_iter()
        .map(|p| ("home", p))
        .chain(rooms.into_iter().map(|p| ("room", p)))
        .chain(other.into_iter().map(|p| ("other", p)))
    {
        if path.trim().is_empty() || !seen.insert(path) {
            if Some(path) == home {
                reason = Some("unverified");
            }
            reasons.insert("Cannot resolve a saved conversation.");
            continue;
        }
        let chat = details.get(path);
        let unavailable = chat.is_some_and(|c| c.unavailable);
        if unavailable {
            if kind == "home" {
                reason = Some("unverified");
            } else {
                reasons.insert("Cannot verify a conversation.");
            }
        }
        let key = momo_base::sha256_hex(json!([bot.id, path]).to_string().as_bytes());
        list.push(json!({
            "key":key,"kind":kind,"provider":chat.and_then(|c|c.provider),
            "open":chat.is_some_and(|c|c.open),"unavailable":unavailable
        }));
    }
    if reason == Some("unverified") {
        reasons.insert("Cannot verify the Home conversation.");
    }
    issues.extend(
        reasons
            .into_iter()
            .map(|reason| format!("{} · {reason}", bot.name)),
    );
    json!({"bot":bot.id,"name":bot.name,"chats":list,"homeReason":reason})
}

// Add tagged, open conversations to a temporary registration only. The
// session store must verify each journal, even if Home is not set.
pub(super) fn include_open(
    bots: &mut [BotRecord],
    state: &HostState,
    room: &RoomRecord,
) -> Vec<String> {
    let mut issues = BTreeSet::new();
    for bot in bots {
        if room
            .threads
            .get(&bot.id)
            .is_some_and(|path| bot.room_chat(path).is_none())
        {
            issues.insert(format!(
                "{} · Cannot verify the group conversation.",
                bot.name
            ));
        }
        for tab in &state.tabs {
            if tab.device.is_some()
                || tab.agent_worker
                || tab.native_handle.as_ref().is_some_and(|h| h.is_worker())
            {
                continue;
            }
            let tagged = tab.bot_chat_id.as_deref() == Some(&bot.id);
            let folder = same_bot_cwd(&tab.cwd, &bot.folder);
            if !tagged && !folder {
                continue;
            }
            let path = tab
                .session_path
                .as_deref()
                .or_else(|| tab.native_handle.as_ref().map(|h| h.native_id.as_str()))
                .and_then(|p| current(bot, p));
            if !folder
                || (!tagged
                    && (tab.bot_chat_id.is_some() || !path.is_some_and(|p| bot.has_session(p))))
            {
                issues.insert(format!(
                    "{} · Cannot verify ownership of an open conversation.",
                    bot.name
                ));
                continue;
            }
            if tab.failure.is_some()
                || matches!(tab.status, TabStatus::Error | TabStatus::Exited)
                || tab.hidden
                || tab.resuming
                || tab.busy
                || !tab.asks.is_empty()
                || super::super::room_runs::goes_on(tab)
            {
                issues.insert(format!(
                    "{} · Cannot verify a conversation. Finish running turns and pending requests first.",
                    bot.name
                ));
            }
            match path {
                None => {
                    issues.insert(format!(
                        "{} · Cannot identify an open conversation.",
                        bot.name
                    ));
                }
                Some(p) if !bot.has_session(p) => bot.sessions.push(p.to_owned()),
                _ => (),
            }
        }
    }
    issues.into_iter().collect()
}

fn project(
    bot: &BotRecord,
    state: &HostState,
    summary: &ChatSummary,
    captured: &Value,
    issues: &mut Vec<String>,
) -> Value {
    let mut details = BTreeMap::new();
    for row in captured[&bot.id].as_array().into_iter().flatten() {
        let Some(key) = row["logicalId"].as_str() else {
            continue;
        };
        let provider = serde_json::from_value::<crate::agent::BackendId>(row["backend"].clone())
            .ok()
            .map(|b| b.canonical_name());
        let mut chat = Chat {
            provider,
            ..Default::default()
        };
        for tab in &state.tabs {
            if tab.device.is_some() || tab.agent_worker {
                continue;
            }
            let Some(path) = tab
                .session_path
                .as_deref()
                .or_else(|| tab.native_handle.as_ref().map(|h| h.native_id.as_str()))
            else {
                continue;
            };
            if row["source"] != path
                && !row["aliases"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|p| p == path))
            {
                continue;
            }
            chat.open = true;
            chat.unavailable |=
                tab.failure.is_some() || matches!(tab.status, TabStatus::Error | TabStatus::Exited);
        }
        details.insert(key, chat);
    }
    review(
        bot,
        summary.home.as_deref(),
        summary.rooms.iter().map(String::as_str),
        summary.other.iter().map(String::as_str),
        summary.home_reason.map(|r| match r {
            HomeReason::NotSet => "notSet",
            HomeReason::Unverified => "unverified",
        }),
        &details,
        issues,
    )
}

pub(super) async fn inventory(
    ctx: &IpcContext,
    bots: &mut [BotRecord],
    state: &HostState,
    room: &RoomRecord,
) -> (Vec<Value>, Vec<String>) {
    let mut issues = include_open(bots, state, room);
    let mut rows = Vec::new();
    let inspected = ownership::preview(ctx, state, bots);
    if let Err(error) = &inspected {
        // A combined failure can be a cross-bot conflict. Individual checks
        // below are diagnostic only and must never clear this blocker.
        issues.push(format!(
            "Cannot verify all conversations together. {}.",
            crate::agentctl::journal::ownership::HistoryIssue::reason(error)
        ));
    }
    for bot in bots {
        let one = std::slice::from_ref(&*bot);
        let individual;
        let before = match &inspected {
            Ok(all) => all.get(&bot.id),
            Err(_) => {
                individual = ownership::preview(ctx, state, one).ok();
                individual.as_ref().and_then(|map| map.get(&bot.id))
            }
        };
        let Some(before) = before else {
            issues.push(format!(
                "{} · Cannot verify a conversation. Check the agent, journal and access.",
                bot.name
            ));
            rows.push(json!({"bot":bot.id,"name":bot.name,"homeReason":"unverified","chats":[]}));
            continue;
        };
        let mut captured = Value::Null;
        if let Some(reason) = &before.home_issue {
            issues.push(reason.clone());
        } else if before.home_reason != Some(HomeReason::Unverified) {
            match ownership::capture(ctx, state, one).await {
                Err(error) => issues.push(super::data::board_error(error).message()),
                Ok(data) if ownership::summary(&data)
                    .is_ok_and(|map| map.get(&bot.id) == Some(before)) => {
                    captured = data;
                }
                _ => issues.push(format!(
                    "{} · Cannot preserve a conversation. Check for changed history or attachments without embedded data.",
                    bot.name
                )),
            }
        }
        rows.push(project(bot, state, before, &captured, &mut issues));
    }
    (rows, issues)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn summary_never_exposes_handles_or_silently_picks_an_unverified_home() {
        let bot = BotRecord {
            name: "One".into(),
            id: "one".into(),
            ..Default::default()
        };
        for (home, reason) in [
            (None, Some("notSet")),
            (None, Some("unverified")),
            (Some("private-home"), None),
        ] {
            let mut issues = vec![];
            let row = review(
                &bot,
                home,
                ["private-group"],
                ["private-other"],
                reason,
                &BTreeMap::new(),
                &mut issues,
            );
            assert_eq!(row["homeReason"], json!(reason));
            assert_eq!(issues.is_empty(), reason != Some("unverified"));
            assert_eq!(
                row["chats"].as_array().unwrap().len(),
                2 + usize::from(home.is_some())
            );
            assert!(!row.to_string().contains("private-"));
        }
        let mut issues = vec![];
        let row = review(
            &bot,
            Some("private-home"),
            ["private-home"],
            [],
            None,
            &BTreeMap::new(),
            &mut issues,
        );
        assert_eq!(row["homeReason"], "unverified");
        assert!(!issues.is_empty());
    }
}
