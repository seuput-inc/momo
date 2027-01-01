//! Bot-owned conversations only. Source names are opaque keys for rebasing
//! room and board links, never paths to open or handles to resume here.
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agent::journal::ownership::{LOGICAL_CHAT, MOVE, OWNER};
use crate::agent::journal::{PENDING_NATIVE_PREFIX, SessionMail};
use crate::agent::{
    BackendId, ConversationMessage, ConversationRole, JournalHeader, JournalStore, ProviderCliKind,
    ResumeHandle,
};
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::ownership::{Claim, HistoryIssue, Ledger, Phase};
use crate::agentctl::service::host::HostState;
use crate::ipc::IpcContext;
use crate::schedules::rules::native_session_id;

mod summary;
pub use summary::{ChatSummary, HomeReason, preview, summary};

type Chats = BTreeMap<String, Vec<Chat>>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Chat {
    source: String,
    aliases: BTreeSet<String>,
    logical_id: String,
    backend: BackendId,
    home: bool,
    room: bool,
    title: Option<String>,
    created: u64,
    messages: Vec<(u64, ConversationMessage)>,
    reports: Vec<(usize, SessionMail)>,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or unavailable bot conversation",
    )
}

fn issue(reason: &'static str) -> io::Error {
    HistoryIssue::error(io::ErrorKind::InvalidData, reason)
}

fn supported(backend: BackendId) -> io::Result<()> {
    match backend {
        BackendId::ProviderCli(ProviderCliKind::GenericPty) | BackendId::Omp => {
            Err(HistoryIssue::error(
                io::ErrorKind::Unsupported,
                format!("Cannot transfer {backend} conversations"),
            ))
        }
        _ => Ok(()),
    }
}

fn hidden(state: &HostState) -> io::Result<Vec<String>> {
    super::ipc::peer::hidden_paths(state.prefs_file.as_deref().ok_or_else(invalid)?)
        .map_err(|_| invalid())
}

fn visible(state: &HostState, hidden: &[String], path: &str) -> io::Result<()> {
    if hidden
        .iter()
        .any(|key| key == path || crate::agentctl::journal::items::lists_conversation(key, path))
    {
        return Err(issue("conversation is hidden"));
    }
    if state.deleted_at_path(path, None).is_some()
        || state.deleted_local_id(path).is_some()
        || super::deleted::has(path, None)
        || super::deleted::mutating(path, None)
    {
        return Err(issue("conversation is deleted or being deleted"));
    }
    for tab in state
        .tabs
        .iter()
        .filter(|tab| tab.device.is_none() && tab.session_path.as_deref() == Some(path))
    {
        if tab.hidden {
            return Err(issue("conversation is hidden"));
        }
        if tab.busy || tab.resuming || !tab.asks.is_empty() {
            return Err(issue(
                "conversation is busy, resuming or awaiting a response",
            ));
        }
    }
    Ok(())
}

fn registered(profile: &Path, bot: &BotRecord, path: &str) -> io::Result<ResumeHandle> {
    if Path::new(path).is_absolute() {
        supported(BackendId::Omp)?;
    }
    if path.starts_with("momo-journal:") {
        return super::bot_journal_resume(profile, path)
            .ok_or_else(|| issue("journal reference is missing or unreadable"));
    }
    if !native_session_id(path) {
        return Err(issue("invalid saved session ID"));
    }
    let mut journals = super::bot_chat_journals(profile, &bot.folder, path);
    if journals.foreign || journals.owned.len() > 1 {
        return Err(issue("journal is unreadable or ownership is ambiguous"));
    }
    if journals.owned.is_empty() {
        return Err(issue("registered journal is missing or unreadable"));
    }
    Ok(journals.owned.remove(0))
}

fn valid_bot_id(id: &str) -> bool {
    !id.trim().is_empty() && !id.contains(['/', '\\']) && !id.chars().any(char::is_control)
}

fn valid_logical_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

struct Verified {
    header: JournalHeader,
    aliases: BTreeSet<String>,
    logical_id: String,
    room: bool,
}

fn unresolved_home(bot: &BotRecord) -> bool {
    match &bot.home {
        Some(home) => bot.superseded_sessions.contains_key(home),
        None => bot.home_handle.is_some(),
    }
}

fn inspect<T>(
    ctx: &IpcContext,
    state: &HostState,
    bots: &[BotRecord],
    new: impl Fn(&BotRecord) -> io::Result<T>,
    mut visit: impl FnMut(&mut T, &JournalStore, &str, bool, io::Result<Verified>) -> io::Result<()>,
) -> io::Result<BTreeMap<String, T>> {
    let profile = ctx.user_data.as_deref().ok_or_else(invalid)?;
    let store = JournalStore::new(profile.join("agent-journals"));
    let concealed = hidden(state)?;
    let workers =
        crate::agentctl::service::paired_item::bound_sessions(profile).ok_or_else(invalid)?;
    let verify = |bot: &BotRecord, path: &String| {
        visible(state, &concealed, path)?;
        let handle = registered(profile, bot, path)?;
        supported(handle.backend)?;
        let id = handle.journal_id().ok_or_else(invalid)?;
        let reference = super::journal_ref(handle.backend, &id);
        let mut aliases: BTreeSet<_> = bot
            .superseded_sessions
            .iter()
            .filter(|(_, now)| *now == path)
            .map(|(old, _)| old.clone())
            .collect();
        aliases.extend([handle.native_id.clone(), reference]);
        aliases.remove(path);
        if handle.is_worker() {
            return Err(issue("conversation belongs to a worker"));
        }
        if super::agent_journal_hidden(profile, &concealed, &handle) {
            return Err(issue("journal is hidden"));
        }
        for key in std::iter::once(path).chain(&aliases) {
            visible(state, &concealed, key)?;
            if workers.contains(key) {
                return Err(issue("conversation is bound to a paired worker"));
            }
            if bots
                .iter()
                .any(|other| other.id != bot.id && other.has_session(key))
            {
                return Err(issue("conversation is shared with another bot"));
            }
        }
        let header = store
            .header(&id)
            .map_err(|_| issue("journal header is unreadable"))?
            .ok_or_else(|| issue("journal header is missing"))?;
        if !super::bot_chat_header_matches(&header, handle.backend, &handle.native_id, &bot.folder)
            || header
                .metadata
                .get(OWNER)
                .is_some_and(|owner| owner != &bot.id)
        {
            return Err(issue("journal header does not match the bot or backend"));
        }

        let logical_id = header
            .metadata
            .get(LOGICAL_CHAT)
            .cloned()
            .unwrap_or_else(|| crate::sha256_hex(format!("{}:{id}", bot.id).as_bytes()));
        if !valid_logical_id(&logical_id) {
            return Err(issue("journal has an invalid logical conversation ID"));
        }
        let room = bot.is_room_chat(path) || aliases.iter().any(|alias| bot.is_room_chat(alias));
        if bot.home.as_ref() == Some(path)
            && (room
                || bot.home_handle.as_ref().is_some_and(|h| {
                    h.is_worker() || h.backend != handle.backend || h.native_id != handle.native_id
                }))
        {
            return Err(issue(
                "Home conflicts with the group conversation or the saved resume identity",
            ));
        }
        Ok(Verified {
            header,
            aliases,
            logical_id,
            room,
        })
    };
    let mut seen = BTreeSet::new();
    let mut logical = BTreeSet::new();
    let mut result = BTreeMap::new();
    for bot in bots {
        if bot.moving.is_some() || !valid_bot_id(&bot.id) || result.contains_key(&bot.id) {
            return Err(invalid());
        }
        let mut entry = new(bot)?;
        let mut known = BTreeSet::new();
        for path in bot
            .sessions
            .iter()
            .chain(&bot.home)
            .chain(&bot.room_chats)
            .chain(bot.chat_pins.iter().map(|pin| &pin.path))
            .chain(bot.superseded_sessions.values())
        {
            if bot.superseded_sessions.contains_key(path) || !known.insert(path) {
                continue;
            }
            let context = |error: io::Error| {
                let role = if bot.home.as_ref() == Some(path) {
                    "Home"
                } else if bot.is_room_chat(path) {
                    "group"
                } else {
                    "other"
                };
                let key = crate::sha256_hex(format!("{}:{path}", bot.id).as_bytes());
                HistoryIssue::error(
                    error.kind(),
                    format!(
                        "{} · {role} session {} · {}",
                        bot.name,
                        &key[..10],
                        HistoryIssue::reason(&error)
                    ),
                )
            };
            let verified = verify(bot, path).map_err(context);
            if let Ok(row) = &verified
                && (!seen.insert(row.header.journal_id.clone())
                    || !logical.insert(row.logical_id.clone()))
            {
                return Err(context(issue("duplicate journal or logical conversation")));
            }
            let valid_header = verified.is_ok();
            visit(
                &mut entry,
                &store,
                path,
                bot.home.as_ref() == Some(path),
                verified,
            )
            .map_err(|error| if valid_header { context(error) } else { error })?;
        }
        result.insert(bot.id.clone(), entry);
    }
    if concealed != hidden(state)? {
        return Err(invalid());
    }
    Ok(result)
}

pub async fn capture(ctx: &IpcContext, state: &HostState, bots: &[BotRecord]) -> io::Result<Value> {
    let chats = inspect(
        ctx,
        state,
        bots,
        |bot| {
            // Never silently turn an unresolved Home into a bot with no Home.
            if unresolved_home(bot) {
                return Err(invalid());
            }
            Ok(Vec::new())
        },
        |rows, store, path, home, verified| {
            let Verified {
                header,
                aliases,
                logical_id,
                room,
            } = verified?;
            let mut saved = store
                .portable_history(&header.journal_id)
                .map_err(|_| issue("cannot read portable message and attachment history"))?;
            if saved.backend != Some(header.backend)
                || saved.cwd != header.cwd
                || saved.messages.len() != saved.message_timestamps.len()
            {
                return Err(issue(
                    "journal backend, working folder or message timestamps changed",
                ));
            }
            for message in &mut saved.messages {
                for attachment in &mut message.attachments {
                    // Only the actual embedded payload travels, never a file capability.
                    attachment.path = None;
                }
            }
            let mut reports = Vec::new();
            for (key, mut mail) in saved.mail {
                let position = *saved.mail_positions.get(&key).ok_or_else(invalid)?;
                mail.wake = false;
                mail.accepted = true;
                // Drop routing, dispatch, approval and session references.
                if let Some(fields) = mail.details.as_object_mut() {
                    fields.retain(|key, _| report_field(key));
                }
                reports.push((position, mail));
            }
            reports.sort_by_key(|(at, m)| (*at, m.timestamp));

            rows.push(Chat {
                source: path.to_owned(),
                aliases,
                logical_id,
                backend: header.backend,
                home,
                room,
                title: header.assigned_title().cloned(),
                created: header.created_at_ms,
                messages: saved
                    .message_timestamps
                    .into_iter()
                    .zip(saved.messages)
                    .collect(),
                reports,
            });
            Ok(())
        },
    )?;
    validate(&chats)?;
    Ok(serde_json::to_value(chats)?)
}

fn validate(chats: &Chats) -> io::Result<()> {
    let mut paths = BTreeSet::new();
    let mut logical = BTreeSet::new();
    for rows in chats.values() {
        if rows.iter().filter(|row| row.home).count() > 1 {
            return Err(invalid());
        }
        for row in rows {
            supported(row.backend)?;
            if row.home && row.room
                || !logical.insert(&row.logical_id)
                || !valid_logical_id(&row.logical_id)
                || std::iter::once(&row.source).chain(&row.aliases).any(|key| {
                    key.trim().is_empty() || key.chars().any(char::is_control) || !paths.insert(key)
                })
            {
                return Err(invalid());
            }
            for (_, message) in &row.messages {
                if message.role != ConversationRole::User && !message.attachments.is_empty()
                    || message.attachments.iter().any(|a| a.path.is_some())
                    || crate::agent::attachments::validate(row.backend, &message.attachments)
                        .is_err()
                {
                    return Err(invalid());
                }
            }
            let mut keys = BTreeSet::new();
            let mut previous = 0;
            for (at, mail) in &row.reports {
                if *at < previous
                    || *at > row.messages.len()
                    || !mail.key.starts_with("momo-mail:")
                    || !keys.insert(&mail.key)
                    || mail.wake
                    || !mail.accepted
                    || !(mail.content.is_string() || mail.content.is_array())
                    || !mail.details.is_object()
                {
                    return Err(invalid());
                }
                previous = *at;
                validate_report(mail)?;
            }
        }
    }
    Ok(())
}

fn report_field(key: &str) -> bool {
    matches!(
        key,
        "id" | "from" | "kind" | "text" | "silent" | "attachments"
    )
}

fn validate_report(mail: &SessionMail) -> io::Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    if !mail.details.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, v)| {
            report_field(key)
                && match key.as_str() {
                    "silent" => v.is_boolean(),
                    "attachments" => v.is_array(),
                    _ => v.is_string() || v.is_null(),
                }
        })
    }) {
        return Err(invalid());
    }
    let mut images = 0;
    for block in mail.content.as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") if block["text"].is_string() => {}
            Some("image") => {
                let mut payloads = ["data", "dataBase64", "data_base64"]
                    .into_iter()
                    .filter_map(|key| block.get(key));
                let data = payloads
                    .next()
                    .and_then(Value::as_str)
                    .ok_or_else(invalid)?;
                if payloads.next().is_some() || block.get("path").is_some() {
                    return Err(invalid());
                }
                if data.is_empty() || STANDARD.decode(data).is_err() {
                    return Err(invalid());
                }
                images += 1;
            }
            _ => return Err(invalid()),
        }
    }
    if let Some(files) = mail.details["attachments"].as_array()
        && (files.len() != images || files.iter().any(|f| f.get("path").is_some()))
    {
        return Err(invalid());
    }
    Ok(())
}

fn prepare(
    profile: &Path,
    ids: &BTreeSet<String>,
    chats: &Value,
) -> io::Result<(Chats, BTreeMap<BackendId, String>)> {
    let rows: Chats = serde_json::from_value(chats.clone()).map_err(|_| invalid())?;
    // Nested transcript types also serve older journals and tolerate new
    // fields. A transfer must not silently discard any of them.
    if ids.is_empty() || !ids.iter().eq(rows.keys()) || serde_json::to_value(&rows)? != *chats {
        return Err(invalid());
    }
    validate(&rows)?;
    let mut accounts = BTreeMap::new();
    for account in crate::accounts::AccountRegistry::load_accounts_readonly(profile) {
        if account.enabled && account.status == crate::accounts::AccountStatus::Ready {
            accounts.entry(account.backend).or_insert(account.id);
        }
    }
    for row in rows.values().flatten() {
        if !accounts.contains_key(&row.backend) {
            return Err(io::Error::other(format!(
                "No ready local account for {}",
                row.backend
            )));
        }
    }
    Ok((rows, accounts))
}

pub fn check(profile: &Path, ids: &BTreeSet<String>, chats: &Value) -> io::Result<()> {
    prepare(profile, ids, chats).map(|_| ())
}

fn reserved(profile: &Path, claim: &Claim, cancelling: bool) -> io::Result<()> {
    let ledger = Ledger::load(profile)?;
    let entry = ledger.get(&claim.operation).ok_or_else(invalid)?;
    if entry.claim != *claim
        || !(entry.phase == Phase::Reserved || cancelling && entry.phase == Phase::Cancelled)
    {
        return Err(invalid());
    }
    Ok(())
}

fn destination(claim: &Claim, row: &Chat) -> String {
    let name = crate::sha256_hex(format!("{}:{}", claim.operation, row.logical_id).as_bytes());
    if matches!(row.backend, BackendId::DirectApi(_)) {
        format!("direct:{name}")
    } else {
        format!("{PENDING_NATIVE_PREFIX}{name}")
    }
}

pub fn install(
    profile: &Path,
    claim: &Claim,
    bots: &mut [BotRecord],
    chats: &Value,
) -> io::Result<BTreeMap<String, String>> {
    reserved(profile, claim, false)?;
    let (rows, accounts) = prepare(profile, &claim.bots, chats)?;
    if bots.len() != rows.len()
        || bots.iter().map(|b| &b.id).collect::<BTreeSet<_>>() != rows.keys().collect()
        || bots
            .iter()
            .any(|b| !Path::new(&b.folder).is_absolute() || b.moving.is_some())
    {
        return Err(invalid());
    }
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut mapped = BTreeMap::new();
    let mut staged = bots.to_vec();
    for bot in &mut staged {
        let mut sessions = Vec::new();
        let mut rooms = Vec::new();
        let mut home = None;
        for row in &rows[&bot.id] {
            let path = destination(claim, row);
            let mut handle = ResumeHandle::new(row.backend, &path);
            handle.cwd = Some(bot.folder.clone().into());
            handle.set_account_id(&accounts[&row.backend]);
            let id = handle.journal_id().ok_or_else(invalid)?;
            if super::deleted::has_of(&path, None, Some(row.backend))
                || super::deleted::has(&super::journal_ref(row.backend, &id), None)
            {
                return Err(invalid());
            }
            let mut header = JournalHeader::new(id, row.backend);
            header.cwd.clone_from(&handle.cwd);
            header.created_at_ms = row.created;
            header.metadata = BTreeMap::from([
                (MOVE.into(), claim.operation.clone()),
                (OWNER.into(), bot.id.clone()),
                (LOGICAL_CHAT.into(), row.logical_id.clone()),
                ("catalogNativeId".into(), path.clone()),
                ("accountId".into(), accounts[&row.backend].clone()),
            ]);
            if let Some(title) = &row.title {
                header.metadata.insert("sessionTitle".into(), title.clone());
            }
            store
                .stage_conversation(header, &row.messages, &row.reports)
                .map_err(io::Error::other)?;
            for name in std::iter::once(&row.source).chain(&row.aliases) {
                mapped.insert(name.clone(), path.clone());
            }
            if row.home {
                home = Some(handle);
            }
            if row.room {
                rooms.push(path.clone());
            }
            sessions.push(path);
        }
        if !bot.sessions.is_empty() && bot.sessions != sessions
            || !bot.room_chats.is_empty() && bot.room_chats != rooms
            || !bot.chat_pins.is_empty()
            || !bot.superseded_sessions.is_empty()
            || bot.home_handle.is_some() && bot.home_handle != home
            || bot.home.is_some() && bot.home.as_ref() != home.as_ref().map(|h| &h.native_id)
        {
            return Err(invalid());
        }
        bot.home = home.as_ref().map(|h| h.native_id.clone());
        bot.home_handle = home;
        bot.sessions = sessions;
        bot.room_chats = rooms;
        if bot.group_model.is_some() {
            bot.model_due = bot.home.iter().chain(&bot.room_chats).cloned().collect();
        }
    }
    reserved(profile, claim, false)?;
    bots.clone_from_slice(&staged);
    Ok(mapped)
}

pub fn rollback(profile: &Path, claim: &Claim) -> io::Result<()> {
    reserved(profile, claim, true)?;
    let store = JournalStore::new(profile.join("agent-journals"));
    for id in store.list_ids().map_err(io::Error::other)? {
        let Some(header) = store.header(&id).map_err(io::Error::other)? else {
            continue;
        };
        if header.metadata.get(MOVE) == Some(&claim.operation)
            && header
                .metadata
                .get(OWNER)
                .is_some_and(|bot| claim.bots.contains(bot))
        {
            store
                .delete(&id, Some(header.backend))
                .map_err(io::Error::other)?;
        }
    }
    Ok(())
}

pub(super) fn published(ledger: &Ledger, header: &JournalHeader) -> bool {
    match (header.metadata.get(MOVE), header.metadata.get(OWNER)) {
        (None, None) => true,
        (Some(operation), Some(owner)) => ledger.get(operation).is_some_and(|entry| {
            entry.phase == Phase::Active
                && entry.claim.bots.contains(owner)
                && !ledger.blocked(owner)
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
