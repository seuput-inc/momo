//! Local preview metadata only. A tab is never promoted to Home by inference.
//! The transcript store must still authorize and capture each conversation.
use super::*;
use crate::agentctl::{
    journal::bots::BotRecord,
    runtime::same_bot_cwd,
    service::{host::HostState, types::TabStatus},
};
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
        (None, Some("notSet")) => Some("notSet"),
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
    if let Some(reason) = reason {
        reasons.insert(if reason == "notSet" {
            "Select and verify the Home conversation before moving this bot."
        } else {
            "Cannot verify the Home conversation."
        });
    }
    issues.extend(
        reasons
            .into_iter()
            .map(|reason| format!("{} · {reason}", bot.name)),
    );
    json!({"bot":bot.id,"name":bot.name,"chats":list,"homeReason":reason})
}

pub(super) fn inventory(
    bots: &[BotRecord],
    state: &HostState,
    room: &RoomRecord,
) -> (Vec<Value>, Vec<String>) {
    let mut rows = Vec::new();
    let mut issues = Vec::new();
    for bot in bots {
        let mut chats = BTreeMap::<&str, Chat>::new();
        let mut reasons = BTreeSet::new();
        let home = bot.home.as_deref().and_then(|p| current(bot, p));

        for path in bot
            .home
            .iter()
            .chain(&bot.sessions)
            .chain(&bot.room_chats)
            .chain(bot.chat_pins.iter().map(|pin| &pin.path))
        {
            if let Some(path) = current(bot, path) {
                chats.entry(path).or_default();
            } else {
                reasons.insert("Cannot resolve a saved conversation.");
            }
        }
        if let Some(path) = home
            && let Some(handle) = &bot.home_handle
        {
            chats.entry(path).or_default().provider = Some(handle.backend.canonical_name());
        }
        if let Some(path) = room.threads.get(&bot.id)
            && bot.room_chat(path).is_none()
        {
            reasons.insert("Cannot verify the group conversation.");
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
                    && (tab.bot_chat_id.is_some() || !path.is_some_and(|p| chats.contains_key(p))))
            {
                reasons.insert("Cannot verify ownership of an open conversation.");
                continue;
            }
            let Some(path) = path else {
                reasons.insert("Cannot identify an open conversation.");
                continue;
            };
            let chat = chats.entry(path).or_default();
            chat.open = true;
            chat.unavailable |=
                tab.failure.is_some() || matches!(tab.status, TabStatus::Error | TabStatus::Exited);
            if tab.busy || !tab.asks.is_empty() || super::super::room_runs::goes_on(tab) {
                reasons.insert("Finish the running conversation and pending requests first.");
            }
            if let Some(provider) = tab
                .native_handle
                .as_ref()
                .map(|h| h.backend)
                .or(tab.backend)
                .map(|b| b.canonical_name())
            {
                if chat.provider.is_some_and(|old| old != provider) {
                    chat.unavailable = true;
                }
                chat.provider = Some(provider);
            }
        }
        for (path, chat) in &mut chats {
            chat.unavailable |= state.deleted_at_path(path, None).is_some()
                || state.deleted_local_id(path).is_some()
                || crate::agent::journal::is_pending_native_id(path);
        }
        issues.extend(
            reasons
                .into_iter()
                .map(|reason| format!("{} · {reason}", bot.name)),
        );
        let (rooms, other): (Vec<_>, Vec<_>) = chats
            .keys()
            .copied()
            .filter(|p| Some(*p) != home)
            .partition(|p| bot.is_room_chat(p));
        rows.push(review(
            bot,
            home,
            rooms,
            other,
            bot.home.is_none().then_some("notSet"),
            &chats,
            &mut issues,
        ));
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
            assert_eq!(issues.is_empty(), home.is_some());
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
