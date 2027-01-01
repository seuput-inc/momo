//! A page's account and backend changes share one reservation on the actual pool entry.
//! Read the old conversation before disturbing its lane. Never publish the new selection
//! before its runtime is ready, and never roll back a tab that has since been replaced.

use std::time::Duration;

use serde_json::{Value, json};

use super::state::{Ctx, Entry, Pool, R, fault};
use crate::accounts::{AccountRegistry, ResolvedAccountSession, SetTabSelectionRequest};
use crate::agent::stock_tail::MAIL_CUSTOM_TYPE;
use crate::agent::types::HistoryMessage;
use crate::agent::{BackendId, DirectApiProvider, ResumeHandle, concrete_model};
use crate::server::Fault;
use crate::sidecar::{self, LaneEvent, LocalCommand, LocalLane};
use crate::usage::rotation::WorkerPool;

const READ_WAIT: Duration = Duration::from_secs(5);
// A ready lane gets one retry including any outstanding delivery.
// Candidate startup has the same independent budget as an ordinary lane.
const RETRY_WAIT: Duration = Duration::from_secs(8);
const UNREAD: &str =
    "Could not read the tab's conversation before switching; restart the tab and try again";

const MAIL_UNREAD: &str = "Could not read which reports the tab's session already took before switching, so it stays where it is; try again shortly";

fn missing() -> Fault {
    fault("tab_not_found", "tab_not_found")
}

fn busy() -> Fault {
    fault("busy", "busy")
}

fn failed(message: impl Into<String>) -> Fault {
    fault("switch_failed", message)
}

/// Routed frames reach the page directly. A desktop lane has no main-side
/// listener to keep the pool's own status, pending starts and file owner in sync.
pub(super) async fn feed_desktop(ctx: &Ctx, tab: &str, lane: &str, event: &LaneEvent) -> R<()> {
    let owner = |pool: &mut Pool| {
        pool.entry(tab)
            .filter(|entry| entry.page.lane.as_deref() == Some(lane))
            .map(|entry| (entry.win_id, entry.backend))
    };
    let Some((win, backend)) = ctx.with(owner) else {
        return Ok(());
    };
    let data = &event.data;
    match event.name.as_str() {
        "sidecar.status" if data["payload"].is_object() => {
            let mut facts = data["payload"].clone();
            facts["statusPayload"] = data["payload"].clone();
            ctx.feed(tab, "status", &facts, false).await?;
            if ctx.out.id() == super::DESKTOP {
                crate::hub::desktop::sessions_changed();
                super::desktop_resume::status(ctx, tab).await?;
            }
        }
        "sidecar.session" if data["identity"].is_object() => {
            if let Some(file) = data["identity"]["sessionFile"]
                .as_str()
                .filter(|f| !f.is_empty())
            {
                ctx.with(|pool| {
                    if let Some(entry) = pool.entry_mut(tab) {
                        confirm_stock_resume(entry, file);
                    }
                });
            }
            ctx.feed(tab, "session", &data["identity"], false).await?;
        }
        "sidecar.tabSession" => {
            // A stock restart can name the session before the first get_state.
            // A CLI's path is only authoritative with its own resume handle.
            if backend.unwrap_or(BackendId::Omp) == BackendId::Omp
                && let Some(path) = data["sessionPath"]
                    .as_str()
                    .filter(|path| path.ends_with(".jsonl"))
            {
                ctx.register_session_file(tab, path).await?;
            }
        }
        "sidecar.resumeHandle" => {
            let Some(handle) = data.get("resumeHandle") else {
                return Ok(());
            };
            ctx.feed(tab, "resumeHandle", handle, false).await?;
            if let (Some(old), Some(new)) = (
                data["movedFrom"].as_str().filter(|id| !id.is_empty()),
                handle["nativeId"].as_str().filter(|id| !id.is_empty()),
            ) {
                move_children(ctx, tab, old, new).await?;
            }
        }
        "sidecar.agentBackend" => {
            if let Some(account) = data["accountId"].as_str().filter(|id| !id.is_empty())
                && let Ok(backend) = serde_json::from_value::<BackendId>(data["backend"].clone())
            {
                // Ready can precede a provider's first model report. Never manufacture a
                // selection here: the pool publishes this value and writes it to both layouts.
                let model = data["model"].as_str().and_then(concrete_model);
                ctx.record_tab_selection(
                    win,
                    tab,
                    Some(account),
                    Some(backend),
                    model,
                    data["subProvider"].as_str(),
                    false,
                    true,
                    true,
                )
                .await?;
            }
        }
        _ => {}
    }
    if ctx.out.id() == super::DESKTOP {
        // A CLI may issue its first id at start or only on the first turn. Check
        // the lane again after the await above. A discarded candidate cannot
        // redirect Home or overwrite a later choice by the owner.
        if record_switch(ctx, tab, lane, || {
            crate::agentctl::service::instance(super::desktop_control::PORT).ok()
        }) {
            // The session observation may already have saved this layout before
            // the restored children's opener and the former ids moved.
            ctx.notify_window_tabs_changed(win).await?;
        }
        super::desktop_control::refresh(ctx).await?;
    }
    Ok(())
}

fn leave_previous_session(entry: &mut Entry, backend: BackendId) {
    if let Some(previous) = &entry.previous_session {
        entry.catalog_identity.continue_from(backend, previous);
        // A dedicated stock lease belongs to the old process.
        entry.bot_chat_port = None;
    }
}

/// A replacement can ask to resume an unwritten file. Only stock's first
/// get_state confirms whether it reopened the file or started a fresh one.
fn confirm_stock_resume(entry: &mut Entry, file: &str) {
    if entry.backend.unwrap_or(BackendId::Omp) == BackendId::Omp
        && let Some(previous) = entry.previous_session.as_deref()
        && entry.session_file.as_deref() == Some(previous)
    {
        if previous == file {
            // Do not attach a later New chat to a successful resume.
            entry.previous_session = None;
        } else {
            leave_previous_session(entry, BackendId::Omp);
        }
    }
}

/// Leave the old identity on the entry until the service exists. Once it
/// accepts a switch, only the registry owns persistence, even on tab close.
fn record_switch(
    ctx: &Ctx,
    tab: &str,
    lane: &str,
    control: impl FnOnce() -> Option<crate::agentctl::service::AgentControl>,
) -> bool {
    let Some((worker, (cwd, previous, mut path, handle))) = ctx.with(|pool| {
        let entry = pool.entry(tab)?;
        Some((Pool::is_worker(entry), switched_identity(entry, lane)?))
    }) else {
        return false;
    };
    let Some(control) = control() else {
        return false;
    };
    let stock = handle.is_none();
    if !worker && let Some(current) = control.switched_home(&cwd, &previous, &path, handle) {
        path = current;
        if std::path::Path::new(&previous).is_absolute() || stock {
            // A switch back to a saved file need not have changed it on disk.
            control
                .host
                .port()
                .connection()
                .send("sessions.changed", &json!({"index":"desktop"}));
        } else {
            crate::hub::desktop::sessions_changed();
        }
    } else {
        control.promote_local_session(&previous, &path);
    }
    ctx.with(|pool| {
        if let Some(entry) = pool.entry_mut(tab) {
            entry.previous_session = None;
            if let Some((file, _)) = &mut entry.former
                && *file == previous
            {
                file.clone_from(&path);
            }
            rebind_children(pool, tab, &previous, &path);
        }
    });
    true
}

/// The sessions opened under this conversation follow its new id.
pub(super) fn rebind_children(
    pool: &mut Pool,
    tab: &str,
    previous: &str,
    current: &str,
) -> Vec<String> {
    let mut moved = Vec::new();
    for child in &mut pool.entries {
        if child.tab_id != tab
            && child.opened_by_device.is_none()
            && child.opened_by_session.as_deref() == Some(previous)
            && child.opened_by.as_deref().is_none_or(|owner| owner == tab)
        {
            child.opened_by_session = Some(current.to_owned());
            moved.push(child.tab_id.clone());
        }
    }
    moved
}

/// The chat in `tab` went on in a new conversation `new` (`movedFrom` of its handle: agy continues a conversation
/// whose pictures filled it): each session it opened keeps it as opener under the new id, here, in main's seed and in
/// the saved layouts, as with a provider naming a pending id (`register_session_file_of`). Left on the old id, a
/// relaunch found no tab holding it, so the bot's worker had no opener: its `momo_report` was refused, its done mail
/// never woke the bot and `momo_sessions {mine}` left it out.
pub(super) async fn move_children(ctx: &Ctx, tab: &str, old: &str, new: &str) -> R<()> {
    if old == new {
        return Ok(());
    }
    let moved = ctx.with(|pool| {
        let local = pool
            .entry(tab)
            .is_some_and(|entry| entry.device.is_none() && !entry.hosted_view);
        if local {
            rebind_children(pool, tab, old, new)
        } else {
            Vec::new()
        }
    });
    let mut wins = Vec::new();
    for child in &moved {
        ctx.push_opener(child);
        if let Some(win) = ctx.with(|pool| pool.entry(child).map(|entry| entry.win_id))
            && !wins.contains(&win)
        {
            wins.push(win);
        }
    }
    for win in wins {
        ctx.notify_window_tabs_changed(win).await?;
    }
    Ok(())
}

fn switched_identity(
    entry: &Entry,
    lane: &str,
) -> Option<(String, String, String, Option<ResumeHandle>)> {
    if entry.previous_session.is_none() || entry.page.lane.as_deref() != Some(lane) {
        return None;
    }
    let cwd = entry.cwd.clone()?;
    let path = entry.session_file.clone()?;
    // A restored, unwritten worker still advertises the queued address until
    // stock identifies its new file. Early status events do not consume it.
    if entry.previous_session.as_ref() == Some(&path) {
        return None;
    }
    let handle = match entry.backend {
        None if path.ends_with(".jsonl") => None,
        None => return None,
        Some(BackendId::Omp) => None,
        Some(backend) => {
            let mut handle = entry.resume_handle.clone()?;
            if handle.backend != backend
                || handle.native_id != path
                || !handle.compatible_with_account(entry.account_id.as_deref())
            {
                return None;
            }
            handle.cwd = Some(cwd.clone().into());
            if let Some(account) = &entry.account_id {
                handle.set_account_id(account);
            }
            Some(handle)
        }
    };
    Some((cwd, entry.previous_session.clone()?, path, handle))
}

/// Keep successive page requests ordered without holding a pool borrow. A tab
/// reopened under the same id has a different entry and queue.
async fn queue(
    ctx: &Ctx,
    win: i64,
    tab: &str,
    token: Option<u64>,
) -> R<tokio::sync::OwnedMutexGuard<()>> {
    let (seq, queue, cancelled) = ctx.with(|pool| {
        let entry = pool
            .entry_mut(tab)
            .filter(|entry| entry.shown_in(win))
            .ok_or_else(missing)?;
        let cancelled = token.is_none() && entry.cancel_quota_retry();
        let entry = pool.entry(tab).ok_or_else(missing)?;
        if !cancelled && pool.selection_busy_except(entry, token) {
            return Err(busy());
        }
        Ok((entry.seq, entry.selection_queue.clone(), cancelled))
    })?;
    if cancelled {
        ctx.quota_idle(tab).await?;
    }
    // A quota decision for a pending prompt must never wait behind a newer pick.
    let guard = if token.is_some() {
        queue.try_lock_owned().map_err(|_| busy())?
    } else {
        queue.lock_owned().await
    };
    ctx.with(|pool| {
        pool.entry(tab)
            .is_some_and(|entry| entry.seq == seq && entry.shown_in(win))
            .then_some(guard)
            .ok_or_else(missing)
    })
}

/// Resolve against the pool's registry at dispatch and commit so a removed
/// account cannot be revived.
pub(crate) async fn set_selection(win: i64, payload: Value) -> R<Value> {
    Ok(match set_selection_in(None, win, payload).await? {
        Ok(()) => json!({"ok":true,"error":null}),
        Err(err) => json!({"ok":false,"error":err.message}),
    })
}

/// Preserve the distinction between a dispatch error and a rejected selection.
pub(super) async fn set_selection_in(pool: Option<u64>, win: i64, payload: Value) -> R<R<()>> {
    let request: SetTabSelectionRequest =
        serde_json::from_value(payload).map_err(Fault::invalid_params)?;
    super::on_pool(pool, move |ctx| {
        Box::pin(async move {
            let ctx = ctx.ok_or_else(missing)?;
            ctx.select_from_picker(win, &request).await
        })
    })
    .await
}

/// Only a continuation tries multiple candidates. Keep the reason to stop
/// trying separate from the original fault that a prompt or a page receives.
#[derive(Debug)]
pub(super) enum SelectionError {
    Source(Fault),
    Other(Fault),
}

impl From<Fault> for SelectionError {
    fn from(error: Fault) -> Self {
        Self::Other(error)
    }
}

impl From<SelectionError> for Fault {
    fn from(error: SelectionError) -> Self {
        match error {
            SelectionError::Source(fault) | SelectionError::Other(fault) => fault,
        }
    }
}

/// Desktop quota switches and manual picks use the same conversation snapshot
/// and replacement lane, committed only after the new runtime is ready.
pub(super) async fn apply_selection(
    ctx: &Ctx,
    win: i64,
    request: &SetTabSelectionRequest,
    token: Option<u64>,
) -> Result<(), SelectionError> {
    let tab = &request.tab_id;
    let selection = queue(ctx, win, tab, token).await?;
    let registry = ctx
        .with(|pool| {
            check(pool, win, tab, token)?;
            Ok::<_, Fault>(pool.accounts_override.clone())
        })?
        .unwrap_or_else(crate::accounts::shared_registry);
    let binding = registry
        .resolve_session(&request.account_id)
        .map_err(failed)?;
    let requested = concrete_model(&request.model_id)
        .map(|id| (id.to_owned(), request.sub_provider.clone()))
        .or_else(|| ctx.selection_fallback(tab, &binding, &registry, &request.model_id));
    let (model, provider) = requested.unzip();
    let target = Choice::new(
        binding.backend,
        binding.account_id,
        model,
        provider.flatten(),
    );
    let change = Change::reserve(ctx, win, tab, target, token)?;
    let manual_change = token.is_none()
        && change.target.model.is_some()
        && change.previous.as_ref() != Some(&change.target);
    change.apply(&registry).await?;
    drop(change);
    drop(selection);
    if manual_change {
        ctx.resume_pending_report(tab, win).await;
    }
    Ok(())
}

fn check<'a>(pool: &'a Pool, win: i64, tab: &str, token: Option<u64>) -> R<&'a Entry> {
    let entry = pool
        .entry(tab)
        .filter(|entry| entry.shown_in(win) && !entry.hosted_view && entry.device.is_none())
        .ok_or_else(missing)?;
    if pool.selection_busy_except(entry, token) || entry.switching_backend {
        return Err(busy());
    }
    Ok(entry)
}

fn waiting(entry: &Entry) -> bool {
    entry.status == "waiting" || entry.needs_account()
}

#[derive(Debug, PartialEq)]
struct Choice {
    backend: BackendId,
    account: String,
    model: Option<String>,
    provider: Option<String>,
}

impl Ctx {
    /// A role sent back by an older viewer cannot replace a chat's model, even
    /// before a sleeping lane has had a chance to read its resume journal.
    pub(super) fn selection_fallback(
        &self,
        tab: &str,
        binding: &ResolvedAccountSession,
        registry: &AccountRegistry,
        requested: &str,
    ) -> Option<(String, Option<String>)> {
        let (same, current) = self.with(|pool| {
            let entry = pool.entry(tab)?;
            let same = entry.backend.unwrap_or(BackendId::Omp) == binding.backend
                && entry.account_id.as_ref() == Some(&binding.account_id)
                && !waiting(entry);
            let current = entry
                .model_id
                .as_deref()
                .and_then(concrete_model)
                .map(|id| (id.to_owned(), entry.sub_provider.clone()));
            Some((same, current))
        })?;
        if same {
            return current;
        }
        registry
            .claude_alias_model(&binding.account_id, requested)
            .map(|id| (id, None))
            .or_else(|| registry.default_model_for(&binding.account_id))
    }
}

impl Choice {
    fn new(
        backend: BackendId,
        account: String,
        model: Option<String>,
        provider: Option<String>,
    ) -> Self {
        let mut provider = provider
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let router =
            |s: &str| s.eq_ignore_ascii_case("openrouter") || s.eq_ignore_ascii_case("open_router");
        let mut model = model.as_deref().and_then(concrete_model).map(str::to_owned);
        if backend == BackendId::DirectApi(DirectApiProvider::OpenRouter)
            && provider.as_deref().is_some_and(router)
        {
            provider = None;
        }
        if backend == BackendId::Omp
            && let Some((prefix, rest)) = model.as_deref().and_then(|id| id.split_once('/'))
        {
            let (prefix, rest) = (prefix.trim(), rest.trim());
            if !prefix.is_empty() && !rest.is_empty() {
                let sub = provider.get_or_insert_with(|| prefix.to_owned());
                // OpenRouter's own ids (openrouter/auto, openrouter/free) include
                // that prefix, as do upstream ids under a different provider.
                if !router(prefix)
                    && sub.eq_ignore_ascii_case(prefix)
                    && concrete_model(rest).is_some()
                {
                    model = Some(rest.to_owned());
                }
            }
        }
        Self {
            backend,
            account,
            model,
            provider,
        }
    }

    fn resolve(&self, registry: &AccountRegistry) -> R<ResolvedAccountSession> {
        registry
            .resolve_session(&self.account)
            .ok()
            .filter(|binding| binding.backend == self.backend)
            .ok_or_else(|| {
                fault(
                    "account_disabled",
                    "Account was disabled or removed while switching.",
                )
            })
    }

    fn model_spec(&self) -> Option<String> {
        if self.backend == BackendId::Omp {
            sidecar::omp_model_selector(self.model.as_deref(), self.provider.as_deref())
        } else {
            self.model.clone()
        }
    }

    fn mirror(&self, tab: &str, binding: &ResolvedAccountSession) -> Value {
        json!({"tab":tab, "backend":self.backend, "accountId":self.account, "modelId":self.model_spec(),
            "subProvider":self.provider, "isolatedEnv":binding.isolated_env})
    }

    async fn set_model(&self, lane: &str, binding: ResolvedAccountSession) -> R<()> {
        sidecar::set_tab_selection(
            lane,
            binding.account_id,
            self.backend,
            self.model.clone().unwrap_or_default(),
            self.provider.clone(),
            binding.isolated_env,
            binding.custom_base_url,
        )
        .await
    }
}

fn history_role(row: &Value) -> Option<&'static str> {
    match row["role"].as_str()?.trim().to_ascii_lowercase().as_str() {
        "assistant" => Some("assistant"),
        "user" => Some("user"),
        "custom" if row["customType"] == MAIL_CUSTOM_TYPE => Some("user"),
        _ => None,
    }
}

fn history_message(row: &Value) -> Option<HistoryMessage> {
    let role = history_role(row)?.to_owned();
    let content = match &row["content"] {
        Value::String(text) => text.trim().to_owned(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str().filter(|s| !s.is_empty()))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned(),
        _ => return None,
    };
    (!content.is_empty()).then_some(HistoryMessage {
        attribution: (role == "user"
            && (row["attribution"] == "agent"
                || (row["role"] == "custom" && row.get("attribution").is_none())))
        .then(|| "agent".into()),
        role,
        content,
    })
}

/// Same compact transcript as the switch handoff. Tool results, thoughts, images and
/// unrelated custom notices do not follow a user to another account.
fn history(
    messages: &[Value],
    mut request: Option<(usize, HistoryMessage)>,
) -> Vec<HistoryMessage> {
    let mut result: Vec<_> = messages
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(index, row)| {
            if request.as_ref().is_some_and(|(at, _)| *at == index) {
                return request.take().map(|(_, prompt)| prompt);
            }
            history_message(row)
        })
        .take(40)
        .collect();
    // Preserve the request once, even when the last 40 turns are all replies.
    if let Some((_, prompt)) = request {
        result.push(prompt);
    }
    result.reverse();
    result
}

/// A quota continuation may have only stock's summary or an image prompt.
/// HistoryMessage carries text, so use stock's image chip and never copy bytes.
fn quota_prompt(row: &Value) -> Option<HistoryMessage> {
    if row["role"] == "compactionSummary" {
        let summary = row["summary"].as_str()?.trim();
        return (!summary.is_empty()).then(|| HistoryMessage {
            attribution: None,
            role: "assistant".into(),
            content: format!("Conversation summary: {summary}"),
        });
    }
    history_message(row).or_else(|| {
        let image = row["content"].as_array()?.iter().any(|part| {
            part["type"] == "image"
                && ["data", "dataBase64", "data_base64"].iter().any(|key| {
                    part[*key]
                        .as_str()
                        .is_some_and(|data| !data.trim().is_empty())
                })
        });
        image.then(|| HistoryMessage {
            attribution: None,
            role: "user".into(),
            content: "[Image]".into(),
        })
    })
}

/// The report ids a session's messages hold (`momo.mail` rows' `details.id`): its journal answers for them, and the
/// session a switch opens instead never will (#781 review).
fn journaled_mail(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|row| row["customType"] == MAIL_CUSTOM_TYPE)
        .filter_map(|row| row["details"]["id"].as_str().filter(|id| !id.is_empty()))
        .map(str::to_owned)
        .collect()
}

/// A missing collection is not evidence of an empty conversation. Keep the
/// lane's refusal (None) distinct for mirrors that route the read to WSL.
async fn lane_messages(lane: &LocalLane, wait: Duration) -> R<Option<Vec<Value>>> {
    let command =
        LocalCommand::from_page(&json!({"type":"get_messages"})).ok_or_else(|| failed(UNREAD))?;
    let Some(mut answer) = lane.command(command, wait).await? else {
        return Ok(None);
    };
    if answer["success"] != true {
        return Err(failed(answer["error"].as_str().unwrap_or(UNREAD)));
    }
    let data = answer.get_mut("data").ok_or_else(|| failed(UNREAD))?;
    for key in ["messages", "entries"] {
        if let Some(Value::Array(rows)) = data.get_mut(key) {
            return Ok(Some(std::mem::take(rows)));
        }
    }
    Err(failed(UNREAD))
}

/// Only a journaled report counts. An adapter may show a report it hasn't taken yet.
async fn lane_mail(lane: &LocalLane, adapter: bool) -> Option<Vec<String>> {
    if !adapter {
        return Some(journaled_mail(&lane_messages(lane, READ_WAIT).await.ok()??));
    }
    let command = LocalCommand::internal(json!({"type":"get_journaled_mail"}));
    let answer = lane.command(command, READ_WAIT).await.ok()??;
    if answer["success"] != true {
        return None;
    }
    let ids = answer["data"]["ids"].as_array()?;
    Some(
        ids.iter()
            .filter_map(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// The report ids a session saved as taken, when its lane cannot say (`Change::left_mail`) or runs no more
/// (`Change::snapshot`): another runtime's journal (`persisted_journaled_mail`), an omp session file's `momo.mail`
/// entries (`saved_session_mail`, the whole file, not the tail the handoff reads). Nothing saved means nothing taken
/// only when no lane runs; a running omp may not have written its file yet, so then, as for a file that cannot be
/// read, it is an error and the switch waits.
fn saved_mail(
    file: Option<&str>,
    handle: Option<&ResumeHandle>,
    running: bool,
) -> Result<Vec<String>, String> {
    if let Some(handle) = handle.filter(|h| h.backend != BackendId::Omp) {
        return crate::agent::ipc::shared_service()
            .registry()
            .persisted_journaled_mail(handle)
            .map_err(|error| error.to_string());
    }
    match file
        .filter(|path| path.ends_with(".jsonl"))
        .map(crate::agent::ipc::saved_session_mail)
    {
        Some(Ok(held)) => Ok(held),
        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound && !running => {
            Ok(Vec::new())
        }
        None if !running => Ok(Vec::new()),
        Some(Err(error)) => Err(error.to_string()),
        None => Err("its lane could not say and it has no saved session".into()),
    }
}

fn startup_failure(entry: &Entry) -> Option<Fault> {
    if !matches!(entry.status.as_str(), "error" | "waiting" | "exited") {
        return None;
    }
    entry.failure.as_ref()?["message"].as_str().map(failed)
}

struct Change<'a> {
    ctx: &'a Ctx,
    win: i64,
    tab: &'a str,
    seq: u64,
    generation: u64,
    previous: Option<Choice>,
    previous_backend: Option<BackendId>,
    handle: Option<ResumeHandle>,
    file: Option<String>,
    lane: Option<String>,
    target: Choice,
    token: Option<u64>,
    desktop: bool,
}

impl Drop for Change<'_> {
    fn drop(&mut self) {
        let ready_omp = self.ctx.with(|pool| {
            let Some(entry) = pool.entry_mut(self.tab).filter(|entry| self.owns(entry)) else {
                return false;
            };
            entry.switching_backend = false;
            entry.switch_target = None;
            entry.mail.switched.notify_waiters();
            entry.page.omp_catalog.is_some()
        });
        // A candidate can already be ready when installed. Only now can its
        // catalog be attributed to the committed account and generation.
        if ready_omp && super::model_catalog::ready(self.ctx, self.tab) {
            crate::tools::omp_ready();
        }
    }
}

impl<'a> Change<'a> {
    fn reserve(
        ctx: &'a Ctx,
        win: i64,
        tab: &'a str,
        target: Choice,
        token: Option<u64>,
    ) -> R<Self> {
        ctx.with(|pool| {
            check(pool, win, tab, token)?;
            let desktop = pool.desktop.is_some();
            let entry = pool.entry_mut(tab).ok_or_else(missing)?;
            let previous = entry
                .account_id
                .as_ref()
                .filter(|_| !waiting(entry))
                .map(|account| {
                    Choice::new(
                        entry.backend.unwrap_or(BackendId::Omp),
                        account.clone(),
                        entry.model_id.clone(),
                        entry.sub_provider.clone(),
                    )
                });
            entry.switching_backend = true;
            entry.switch_gen = entry.switch_gen.wrapping_add(1);
            entry.switch_target = Some((target.account.clone(), target.backend));
            Ok(Self {
                ctx,
                win,
                tab,
                seq: entry.seq,
                generation: entry.switch_gen,
                previous,
                previous_backend: entry.backend,
                handle: entry.resume_handle.clone(),
                file: entry.session_file.clone(),
                lane: entry.page.lane.clone(),
                target,
                token,
                desktop,
            })
        })
    }

    fn owns(&self, entry: &Entry) -> bool {
        entry.seq == self.seq && entry.switch_gen == self.generation && entry.switching_backend
    }

    /// A viewer can disappear or a turn can start during any read.
    fn current<T>(&self, read: impl FnOnce(&Entry) -> T) -> R<T> {
        self.ctx.with(|pool| {
            let entry = pool
                .entry(self.tab)
                .filter(|entry| self.owns(entry) && entry.shown_in(self.win))
                .ok_or_else(missing)?;
            if pool.selection_busy_except(entry, self.token) {
                return Err(busy());
            }
            Ok(read(entry))
        })
    }

    fn preserve(&self) -> bool {
        self.previous.is_none()
            && self.previous_backend == Some(self.target.backend)
            && self
                .handle
                .as_ref()
                .and_then(ResumeHandle::account_id)
                .map_or(
                    matches!(self.target.backend, BackendId::DirectApi(_)),
                    |owner| owner == self.target.account,
                )
    }

    async fn settle(&self) -> R<()> {
        let starting = self.ctx.with(|pool| {
            pool.entry_mut(self.tab)
                .filter(|entry| self.owns(entry))
                .and_then(Entry::command_start)
        });
        // Starting already bounds the wait and checks the original lane and viewer.
        if let Some(start) = starting
            && let Err(error) = start.settle(self.ctx, self.win).await
        {
            return Err(self.current(|entry| startup_failure(entry).unwrap_or(error))?);
        }
        self.current(|entry| {
            if entry.status == "ready" {
                Ok(())
            } else {
                Err(startup_failure(entry).unwrap_or_else(|| failed(UNREAD)))
            }
        })?
    }

    /// A disk read never holds the reservation indefinitely. The worker can
    /// only return data to this request, even if it finishes after the timeout.
    async fn read_saved<T: Send + 'static>(
        &self,
        read: impl FnOnce(Option<&str>, Option<&ResumeHandle>) -> Result<T, String> + Send + 'static,
    ) -> R<T> {
        let (file, handle) = (self.file.clone(), self.handle.clone());
        let task = tokio::task::spawn_blocking(move || read(file.as_deref(), handle.as_ref()));
        let result = tokio::time::timeout(READ_WAIT, task)
            .await
            .map_err(|_| failed(UNREAD))?
            .map_err(Fault::internal)?;
        self.current(|entry| {
            entry.page.lane == self.lane
                && entry.session_file == self.file
                && entry.resume_handle == self.handle
        })?
        .then_some(())
        .ok_or_else(missing)?;
        result.map_err(|error| {
            eprintln!(
                "momo-core: {}: the switch could not read the reports its session took: {error}",
                self.tab
            );
            failed(MAIL_UNREAD)
        })
    }

    fn check_source(&self, source: &LocalLane) -> R<()> {
        self.current(|entry| {
            entry.page.lane == self.lane
                && entry
                    .local_lane
                    .as_ref()
                    .is_some_and(|lane| lane.same_lane(source))
        })?
        .then_some(())
        .ok_or_else(missing)
    }

    fn handoff(rows: &[Value], quota_retry: bool) -> R<Vec<HistoryMessage>> {
        if !quota_retry {
            return Ok(history(rows, None));
        }
        use crate::agentctl::rules::mail::{MailKind, delivery_for};
        // A worker's request can be a waking mail. Passive notes, older
        // prompts and tool results cannot replace the latest request.
        let request = rows
            .iter()
            .rposition(|row| {
                row["role"] == "compactionSummary"
                    || history_role(row) == Some("user")
                        && (row["customType"] != MAIL_CUSTOM_TYPE
                            || row["details"]["kind"]
                                .as_str()
                                .and_then(MailKind::parse)
                                .is_none_or(|kind| delivery_for(kind).trigger_turn))
            })
            .ok_or_else(|| failed(UNREAD))?;
        let prompt = quota_prompt(&rows[request]).ok_or_else(|| failed(UNREAD))?;
        let mut snapshot = history(rows, Some((request, prompt)));
        // A new login cannot resume the previous account's private thread.
        // Preserve evidence of completed work without copying tool payloads.
        let tools = rows[request + 1..]
            .iter()
            .filter(|row| row["role"] == "toolResult" && row["isError"] != true)
            .filter_map(|row| row["toolName"].as_str())
            .collect::<std::collections::BTreeSet<_>>();
        if !tools.is_empty() {
            snapshot.push(HistoryMessage {
                attribution: None,
                role: "assistant".into(),
                content: format!(
                    "Completed tool calls: {}",
                    tools.into_iter().collect::<Vec<_>>().join(", ")
                ),
            });
        }
        Ok(snapshot)
    }

    /// A saved snapshot includes the journal's report ids. A live snapshot
    /// leaves the final read to left_mail unless it was refreshed after delivery.
    async fn snapshot(&self) -> R<Option<(Vec<HistoryMessage>, Option<Vec<String>>)>> {
        let (status, waiting, saved, quota_retry, pending_report) = self.current(|entry| {
            (
                entry.status.clone(),
                waiting(entry),
                entry.resume_handle.is_some()
                    || entry.session_file.is_some()
                    || entry.session_id.is_some()
                    || entry.prompted > 0,
                entry.quota_retry.is_some(),
                entry.pending_report_session == Some(entry.session_generation),
            )
        })?;
        if quota_retry && (waiting || matches!(status.as_str(), "error" | "exited")) {
            return Err(failed(UNREAD));
        }
        if waiting {
            // An invalidated mirror may still hold an in-flight snapshot from
            // before the account disappeared. Let it finish before replacing it.
            if !self.desktop {
                return Ok(None);
            }
            // Only an account-less chat with no running session uses disk history.
            return self
                .read_saved(|file, handle| {
                    let rows = if let Some(handle) = handle.filter(|h| h.backend != BackendId::Omp)
                    {
                        crate::agent::ipc::shared_service()
                            .registry()
                            .persisted_messages(handle)
                    } else if let Some(file) = file.filter(|path| path.ends_with(".jsonl")) {
                        crate::agent::ipc::saved_session_messages(file)
                    } else {
                        Vec::new()
                    };
                    saved_mail(file, handle, false)
                        .map(|held| Some((history(&rows, None), Some(held))))
                })
                .await;
        }
        if matches!(status.as_str(), "error" | "exited") {
            return if saved {
                Err(failed(UNREAD))
            } else if self.desktop {
                Ok(Some((Vec::new(), Some(Vec::new()))))
            } else {
                // A failed mirror can still hold a handoff that has never reached disk.
                Ok(None)
            };
        }
        if status == "asleep" {
            self.ctx.ensure_started(self.tab).await?;
        }
        self.settle().await?;
        let (lane, in_flight) =
            self.current(|entry| (entry.local_lane.clone(), entry.mail.under_way()))?;
        let lane = lane.ok_or_else(|| failed(UNREAD))?;
        // A displayed wake can be newer than the unprocessed report without being
        // accepted yet. Use the receipt-filtered snapshot below for recovery.
        if !pending_report {
            match lane_messages(&lane, READ_WAIT).await {
                Ok(Some(rows)) if !in_flight => {
                    self.check_source(&lane)?;
                    return Ok(Some((Self::handoff(&rows, quota_retry)?, None)));
                }
                // A WSL guest routes get_messages over its guest RPC connection.
                Ok(None) if !self.desktop && !quota_retry => return Ok(None),
                Ok(None) => return Err(failed(UNREAD)),
                Ok(Some(_)) => {}
                Err(error) if error.code == "timeout" => {}
                Err(error) => return Err(error),
            }
        }

        // Only the live session knows the active branch, pending handoff and
        // reports stored separately from chat messages. The reservation holds
        // new mail back. Let any admitted delivery finish before the final read.
        let deadline = tokio::time::Instant::now() + RETRY_WAIT;
        tokio::time::timeout_at(deadline, self.ctx.mail_quiet(self.tab))
            .await
            .map_err(|_| {
                fault(
                    "busy",
                    "Still waiting for a report to arrive. Try switching again shortly.",
                )
            })??;
        self.check_source(&lane)?;
        let mut rows = tokio::time::timeout_at(deadline, lane_messages(&lane, RETRY_WAIT))
            .await
            .map_err(|_| failed(UNREAD))??
            .ok_or_else(|| failed(UNREAD))?;
        let held = if self.previous_backend.is_some_and(|b| b != BackendId::Omp) {
            let held = lane_mail(&lane, true)
                .await
                .ok_or_else(|| failed(MAIL_UNREAD))?;
            // A wake that was only displayed is still in the sender's outbox.
            // It will arrive on the new lane, so do not also copy its body.
            let taken: std::collections::HashSet<_> = held.iter().map(String::as_str).collect();
            rows.retain(|row| {
                row["customType"] != MAIL_CUSTOM_TYPE
                    || row["details"]["id"]
                        .as_str()
                        .is_none_or(|id| taken.contains(id))
            });
            held
        } else {
            journaled_mail(&rows)
        };
        self.check_source(&lane)?;
        Ok(Some((
            Self::handoff(&rows, quota_retry || pending_report)?,
            Some(held),
        )))
    }

    /// The report ids the session this switch leaves answers for, which the chat's new session must never run again:
    /// already collected in `snapshot` from storage or a read after `mail_quiet`, else read now from the lane once
    /// every report under way to it arrived (a report sent meanwhile waits for the switch, `Ctx::mail_admit`).
    /// Only what its journal answers for counts: an omp session's `momo.mail` entries,
    /// another runtime's journaled reports (`get_journaled_mail`), never one it only showed. A lane that cannot say is
    /// answered by what its session saved (`saved_mail`); with nothing to read, the switch fails (`MAIL_UNREAD`) and the
    /// chat stays on the lane whose journal answers the outbox.
    async fn left_mail(&self, saved: Option<Vec<String>>) -> R<Vec<String>> {
        if let Some(held) = saved {
            return Ok(held);
        }
        self.preparing(self.ctx.mail_quiet(self.tab)).await?;
        let adapter = self
            .previous_backend
            .is_some_and(|backend| backend != BackendId::Omp);
        let lane = self.current(|entry| entry.local_lane.clone())?;
        if let Some(source) = &lane
            && let Some(held) = lane_mail(source, adapter).await
        {
            self.check_source(source)?;
            return Ok(held);
        }
        // Its lane is gone or could not say: the session's saved journal or file answers, and with nothing to read
        // the chat stays where it is rather than let a report that session holds run again on the new one.
        let running = lane.is_some();
        self.read_saved(move |file, handle| saved_mail(file, handle, running))
            .await
    }

    /// Same-account model picks stay on the live lane, whose set_model waits
    /// for stock's correlated response and restores the old model on rejection.
    async fn live_model(
        &self,
        registry: &AccountRegistry,
        lane: &str,
    ) -> R<ResolvedAccountSession> {
        self.target
            .set_model(lane, self.target.resolve(registry)?)
            .await?;
        let valid = self
            .current(|entry| entry.page.lane.as_deref() == Some(lane))
            .and_then(|same| same.then_some(()).ok_or_else(missing))
            .and_then(|_| self.target.resolve(registry));
        if valid.is_err()
            && let Some(previous) = &self.previous
            && let Ok(binding) = previous.resolve(registry)
            && self.ctx.with(|pool| {
                pool.entry(self.tab).is_some_and(|entry| {
                    self.owns(entry) && entry.page.lane.as_deref() == Some(lane)
                })
            })
        {
            let _ = previous.set_model(lane, binding).await;
        }
        valid
    }

    // Only interrupt pre-commit waits. Once a candidate is installed, finish
    // binding its session before a competing command reads the new lane.
    async fn preparing<T>(&self, work: impl Future<Output = R<T>>) -> R<T> {
        let Some(mut cancelled) = self.current(|entry| {
            entry
                .quota_retry
                .as_ref()
                .map(|retry| retry.live.subscribe())
        })?
        else {
            return work.await;
        };
        tokio::select! {
            biased;
            _ = cancelled.changed() => Err(busy()),
            result = work => result,
        }
    }

    async fn apply(&self, registry: &AccountRegistry) -> Result<(), SelectionError> {
        let same = self.previous.as_ref().is_some_and(|prev| {
            prev.account == self.target.account && prev.backend == self.target.backend
        });
        if same && self.target.model.is_none() {
            // No concrete selection to send. The provider keeps its own current model.
            return Ok(());
        }
        if same && self.current(|entry| entry.status == "asleep")? {
            self.ctx.ensure_started(self.tab).await?;
        }
        if same && self.current(Entry::is_starting)? {
            self.preparing(self.settle()).await?;
        }
        let fast = same
            && self.lane.is_some()
            && self.current(|entry| {
                entry.status == "ready"
                    && entry.local_lane.is_some()
                    && entry.page.lane == self.lane
            })?;
        let preserve = same || self.preserve();
        let mut next_lane = None;
        let mut saved = None;
        let mut held = Vec::new();
        let mut committed = json!({"tab":self.tab, "k":"selectionCommitted"});
        if fast {
            let binding = self
                .live_model(registry, self.lane.as_deref().ok_or_else(missing)?)
                .await?;
            if !self.desktop {
                committed = self.target.mirror(self.tab, &binding);
                committed["k"] = json!("selectionCommitted");
                committed["liveModel"] = json!(true);
            }
        } else {
            let history = if preserve {
                Some(Vec::new())
            } else {
                self.preparing(self.snapshot())
                    .await
                    .map_err(SelectionError::Source)?
                    .map(|(history, held)| {
                        saved = held;
                        history
                    })
            };
            let binding = self.target.resolve(registry)?;
            let (win, cwd, lane) =
                self.current(|entry| (entry.win_id, entry.cwd.clone(), entry.page.lane.clone()))?;
            if lane != self.lane {
                return Err(missing().into());
            }
            if self.desktop {
                let candidate = self
                    .preparing(self.open_candidate(
                        registry,
                        win,
                        cwd,
                        preserve,
                        history.unwrap_or_default(),
                    ))
                    .await?;
                if !preserve {
                    let reads_mail = saved.is_none();
                    held = self.preparing(self.left_mail(saved)).await?;
                    if reads_mail {
                        // The final journal read can outlive the account or the original viewer.
                        self.check_candidate(registry)?;
                    }
                }
                next_lane = Some(candidate);
            } else {
                // A compatibility pool has a SidecarManager mirror that owns the
                // numbered launch and the old process's invalidation read.
                let mut request = self.target.mirror(self.tab, &binding);
                request["initialHistory"] = json!(history);
                request["preserveSession"] = json!(preserve);
                request["expectedLane"] = json!(self.lane);
                // Read before the mirror replaces the lane.
                if !preserve {
                    held = self.left_mail(saved).await?;
                }
                let result = self.ctx.out.ask_later("switchBackend", &request).await?;
                if result["switched"] != true {
                    return Err(failed(
                        result["error"]
                            .as_str()
                            .unwrap_or("Sidecar rejected backend switch"),
                    )
                    .into());
                }
                let ready = self
                    .settle()
                    .await
                    .and_then(|_| {
                        self.current(|entry| entry.page.lane.as_deref() == result["lane"].as_str())
                    })
                    .and_then(|same| same.then_some(()).ok_or_else(missing))
                    .and_then(|_| self.target.resolve(registry));
                if let Err(err) = ready {
                    self.rollback_mirror(
                        registry,
                        result["lane"].as_str(),
                        result.get("history").unwrap_or(&request["initialHistory"]),
                    )
                    .await;
                    return Err(err.into());
                }
            }
        }
        let (owner, release) = self.ctx.with(|pool| {
            let entry = pool
                .entry_mut(self.tab)
                .filter(|entry| self.owns(entry))
                .ok_or_else(missing)?;
            entry.backend = Some(self.target.backend);
            entry.account_id = Some(self.target.account.clone());
            entry.model_id = self.target.model.clone();
            entry.sub_provider = self.target.provider.clone();
            if self.token.is_none() {
                // A committed manual choice supersedes the original delegation.
                entry.worker_pool = None;
            }
            committed["lane"] = json!(entry.page.lane);
            if !preserve {
                entry.mail.left_session(held.iter().cloned());
            }
            if !preserve && entry.resume_handle == self.handle {
                entry.resume_handle = None;
            }
            if let Some(candidate) = &next_lane {
                self.install_candidate(entry, preserve, &candidate.status);
            }
            let release = !preserve && self.file.is_some() && entry.session_file == self.file;
            Ok::<_, Fault>((entry.win_id, release))
        })?;
        if !preserve
            && !held.is_empty()
            && self.ctx.out.id() == super::DESKTOP
            && let Some(left) = self.file.as_deref()
            && let Ok(control) = crate::agentctl::service::instance(super::desktop_control::PORT)
            && let Some(outbox) = control.host.outbox()
        {
            // Settled where they wait, so no pass sends them to the session that took over, now or after a relaunch.
            outbox.settle_held(left, &held);
        }
        if let Some(candidate) = &mut next_lane {
            self.ctx.with(|pool| {
                if let Some(old) = pool
                    .entry(self.tab)
                    .and_then(|entry| entry.local_lane.as_ref())
                {
                    old.shutdown();
                }
                if let Some(desktop) = &mut pool.desktop {
                    // Open and restart have consumed the candidate's first two sequence numbers.
                    desktop.next.insert(self.tab.into(), 3);
                }
            });
            self.attach_candidate(candidate);
        } else if !self.desktop {
            self.ctx.push(&committed);
        }
        if release {
            self.ctx.unregister_session_file_of(self.seq).await?;
        }
        if let Some(candidate) = &mut next_lane {
            // The candidate can announce its session before ready. Apply that
            // identity only once the lane owns the tab. Subsequent events arrive on the hub.
            for event in &candidate.pending {
                if let Err(error) = feed_desktop(self.ctx, self.tab, &candidate.id, event).await {
                    eprintln!("momo-core: desktop lane event failed: {}", error.message);
                }
            }
        }
        self.ctx.forward_status(self.tab).await?;
        self.ctx.notify_window_tabs_changed(owner).await?;
        Ok(())
    }

    fn attach_candidate(&self, candidate: &mut Candidate) {
        self.ctx.name_lane(self.tab, Some(candidate.id.clone()));
        candidate.installed = true;
        self.ctx.page_status(self.tab, &candidate.status);
        // Ready and bridge events received before ownership bypass the tab's connection hook.
        super::session_prefs::connected(self.ctx, self.tab, self.target.backend == BackendId::Omp);
    }

    fn install_candidate(&self, entry: &mut Entry, preserve: bool, status: &Value) {
        if entry.device.is_none()
            && !entry.hosted_view
            && entry.session_file == self.file
            && self.file.is_some()
            && (!preserve || self.target.backend == BackendId::Omp)
        {
            entry.previous_session = self.file.clone();
            if !preserve {
                leave_previous_session(entry, self.previous_backend.unwrap_or(BackendId::Omp));
            }
        }
        entry.local_status = Some(status.clone());
        entry.status = "ready".into();
        entry.starting = None;
        entry.failure = None;
    }

    /// Rollback belongs to the same entry and generation as the failed launch.
    /// A close, a new lane or an account removed meanwhile wins over this reply.
    async fn rollback_mirror(
        &self,
        registry: &AccountRegistry,
        lane: Option<&str>,
        history: &Value,
    ) {
        if !self.ctx.with(|pool| {
            pool.entry(self.tab)
                .is_some_and(|entry| self.owns(entry) && entry.page.lane.as_deref() == lane)
        }) {
            return;
        }
        let old = self.previous.as_ref().and_then(|previous| {
            let binding = previous.resolve(registry).ok()?;
            Some(previous.mirror(self.tab, &binding))
        });
        let previous = self.previous.as_ref().filter(|_| old.is_some());
        let mut request =
            old.unwrap_or_else(|| json!({"tab":self.tab, "backend":self.previous_backend}));
        request["rollback"] = json!(true);
        request["switchGen"] = json!(self.generation);
        request["initialHistory"] = history.clone();
        request["invalidateAccountId"] = json!(self.target.account);
        request["expectedLane"] = json!(lane);
        if !matches!(
            self.ctx.ask("switchBackend", request).await,
            Ok(Value::Bool(true))
        ) {
            return;
        }
        self.ctx.with(|pool| {
            if let Some(entry) = pool.entry_mut(self.tab).filter(|entry| self.owns(entry)) {
                entry.backend = self.previous_backend;
                entry.account_id = previous.map(|choice| choice.account.clone());
                entry.model_id = previous.and_then(|choice| choice.model.clone());
                entry.sub_provider = previous.and_then(|choice| choice.provider.clone());
                entry.resume_handle = self.handle.clone();
                if previous.is_none() {
                    entry.status = "waiting".into();
                    entry.failure = Some(json!({"code":"needs_account"}));
                }
            }
        });
        let _ = self.ctx.forward_status(self.tab).await;
    }

    async fn candidate_account(&self, preserve: bool) -> R<Value> {
        let mut account = json!({"accountId":self.target.account, "model":self.target.model, "subProvider":self.target.provider});
        // Rotation opens a fresh thread with no handle. Keep the user's selector,
        // never the last level Auto resolved. The destination clamps it to its catalog.
        if !preserve
            && self.previous_backend == Some(self.target.backend)
            && self.target.backend != BackendId::Omp
        {
            let source =
                self.current(|entry| entry.local_lane.clone().filter(|_| entry.status == "ready"))?;
            let effort = if let Some(source) = source {
                self.check_source(&source)?;
                let command = LocalCommand::internal(json!({"type":"get_state","brief":true}));
                let state = source
                    .command(command, READ_WAIT)
                    .await?
                    .ok_or_else(|| failed(UNREAD))?;
                self.check_source(&source)?;
                if state["success"] != true {
                    return Err(failed(UNREAD));
                }
                state["data"]["thinkingConfigured"].clone()
            } else {
                json!(self.handle.as_ref().and_then(|h| h.metadata.get("effort")))
            };
            if effort.is_string() {
                account["effort"] = effort;
            }
        }
        Ok(account)
    }

    /// No mirror in a shell-owned pool. Start an unbound candidate, retaining the
    /// original lane and its sequence through startup. Only its ready receipt can
    /// install it in the tab. A failed candidate is disposed by its guard.
    async fn open_candidate(
        &self,
        registry: &AccountRegistry,
        win: i64,
        cwd: Option<String>,
        preserve: bool,
        history: Vec<HistoryMessage>,
    ) -> R<Candidate> {
        let id = momo_base::snowflake::next();
        let file = preserve.then(|| self.file.clone()).flatten();
        let handle = preserve.then(|| self.handle.clone()).flatten();
        let bot = self.current(|entry| {
            entry
                .bot_chat_id
                .as_ref()
                .filter(|_| preserve && self.target.backend == BackendId::Omp)
                .zip(entry.bot_chat_port)
                .map(|(id, port)| json!({"botChatId":id,"botChatPort":port}))
        })?;
        // Read from the same source as the history, never from a provider's
        // private session. The candidate will re-check ownership on every use.
        let goal = if let (Some(source), Some(session)) = (
            self.current(|entry| entry.local_lane.clone())?,
            self.file.as_ref(),
        ) {
            self.check_source(&source)?;
            let goal = source
                .command(
                    LocalCommand::internal(json!({
                        "type":"get_recovery_goal","session":session
                    })),
                    READ_WAIT,
                )
                .await
                .ok()
                .flatten();
            self.check_source(&source)?;
            goal
        } else {
            None
        };
        let result = self.ctx.desktop_lane(&json!({
            "tab":self.tab, "lane":id, "win":win, "cwd":cwd.ok_or_else(missing)?, "fresh":!preserve,
            "sessionPath":file, "backend":self.target.backend, "resumeHandle":handle, "initialHistory":history,"initialGoal":goal,"botChat":bot,
            "restoredAccount":self.candidate_account(preserve).await?,
        }))?;
        if result["lane"] != id {
            return Err(failed("Replacement runtime failed to open"));
        }
        let lane = sidecar::local_lane(&id).ok_or_else(missing)?;
        let events = super::page::candidate_events(&id);
        lane.restart(&id, 2, file);
        let candidate = Candidate {
            id,
            lane,
            status: Value::Null,
            pending: Vec::new(),
            installed: false,
        };
        self.wait_candidate(registry, candidate, events).await
    }

    async fn wait_candidate(
        &self,
        registry: &AccountRegistry,
        mut candidate: Candidate,
        mut events: tokio::sync::mpsc::UnboundedReceiver<LaneEvent>,
    ) -> R<Candidate> {
        tokio::time::timeout(super::lane::START_WAIT, async {
            while let Some(event) = events.recv().await {
                match event.name.as_str() {
                    "sidecar.status" => {
                        candidate.status = event.data["payload"].clone();
                        match candidate.status["status"].as_str() {
                            Some("ready") => {
                                candidate.pending.push(event);
                                return Ok(());
                            }
                            Some("error" | "waiting" | "exited") => {
                                return Err(failed(
                                    candidate.status["message"]
                                        .as_str()
                                        .or_else(|| candidate.status["failure"]["message"].as_str())
                                        .unwrap_or("Replacement runtime failed to start"),
                                ));
                            }
                            _ => {}
                        }
                    }
                    "sidecar.resumeHandle" | "sidecar.session" | "sidecar.tabSession" => {
                        candidate.pending.push(event)
                    }
                    _ => {}
                }
            }
            Err(failed("Replacement runtime exited before ready"))
        })
        .await
        .map_err(|_| failed("Timed out waiting for replacement runtime to become ready"))??;
        self.check_candidate(registry)?;
        Ok(candidate)
    }

    fn check_candidate(&self, registry: &AccountRegistry) -> R<()> {
        self.target.resolve(registry)?;
        self.current(|entry| entry.page.lane == self.lane)?
            .then_some(())
            .ok_or_else(missing)
    }
}

struct Candidate {
    id: String,
    lane: LocalLane,
    status: Value,
    pending: Vec<LaneEvent>,
    installed: bool,
}

impl Drop for Candidate {
    fn drop(&mut self) {
        if !self.installed {
            self.lane.shutdown();
        }
    }
}

/// Older layouts used `model` and some stored a role selector in `modelId`.
pub(super) fn saved_model(tab: &Value) -> Option<String> {
    saved_model_with(tab, |alias| {
        if tab["device"].is_string() {
            return None;
        }
        let account = tab["accountId"]
            .as_str()
            .or_else(|| tab["resumeHandle"]["metadata"]["accountId"].as_str())?;
        crate::accounts::shared_registry().claude_alias_model(account, alias)
    })
}

/// Look up the alias only when neither legacy field already holds a concrete choice.
fn saved_model_with(tab: &Value, resolve: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let mut fields = ["modelId", "model"]
        .into_iter()
        .filter_map(|key| tab[key].as_str());
    fields
        .clone()
        .find_map(concrete_model)
        .map(str::to_owned)
        .or_else(|| {
            fields
                .find(|s| crate::accounts::models::is_default_alias(s))
                .and_then(resolve)
        })
}

/// The page supplies only an id. Use the new profile's own catalog, never
/// the coordinator's model or a caller-supplied environment.
pub(super) fn bind_omp_sign_in(
    registry: &AccountRegistry,
    acquire: &mut super::windows::Acquire,
    id: &str,
) -> R<()> {
    let account = registry
        .get_account(id)
        .filter(|a| {
            a.enabled
                && a.backend == BackendId::Omp
                && a.storage
                    == crate::accounts::AccountStorageSummary::OmpProfile { isolated: true }
        })
        .ok_or_else(|| {
            fault(
                "needs_account",
                "An enabled isolated OMP account is required.",
            )
        })?;
    let model = account
        .cached_models
        .first()
        .filter(|m| concrete_model(&m.id).is_some())
        .ok_or_else(|| failed("No model available for OMP sign-in."))?;
    let choice = Choice::new(
        BackendId::Omp,
        account.id,
        Some(model.id.clone()),
        model.sub_provider.clone(),
    );
    choice.resolve(registry)?;
    acquire.backend = Some(choice.backend);
    acquire.account_id = Some(choice.account);
    acquire.model_id = choice.model;
    acquire.sub_provider = choice.provider;
    acquire.omp_sign_in = true;
    Ok(())
}

/// Resolve the account before opening a native lane. A saved owner always wins
/// over a role or a process-wide default. The lane rechecks its isolation at
/// spawn, including a switch that raced account removal.
pub(super) fn launch_account(item: &Value) -> R<Value> {
    select_launch(&crate::accounts::shared_registry(), item)
}

/// The account a Provider CLI or Direct API handle's own journal names, while that account is still registered for the
/// handle's backend.
fn journal_owner(registry: &AccountRegistry, handle: &ResumeHandle) -> Option<String> {
    if !matches!(
        handle.backend.kind(),
        crate::agent::BackendKind::ProviderCli | crate::agent::BackendKind::DirectApi
    ) {
        return None;
    }
    let id = crate::agent::JournalStore::new(registry.user_data().join("agent-journals"))
        .owner_account(handle)?;
    registry
        .get_account(&id)
        .is_some_and(|account| account.backend == handle.backend)
        .then_some(id)
}

/// A role with no eligible account is a successful lookup with no backend.
/// Never substitute the caller's backend for it or mask a binding error.
pub(super) fn local_worker_backend(
    registry: &AccountRegistry,
    current: BackendId,
    request: &Value,
) -> R<Option<BackendId>> {
    let route = &request["workerRoute"];
    if let Some(selector) = request["requestedModel"].as_str() {
        return match explicit_worker(registry, selector, None)? {
            ExplicitWorker::Selected(start) => Ok(start.backend),
            ExplicitWorker::Unavailable(_) => Ok(None),
            ExplicitWorker::Unlisted => role_worker_backend(registry, current, route).map(Some),
        };
    }
    if route.is_null() {
        return role_worker_backend(registry, current, route).map(Some);
    }
    let (accounts, config) = registry.launch_snapshot().map_err(failed)?;
    let selected = select_from_accounts(
        registry,
        &worker_launch(route),
        &accounts,
        &config,
        None,
        true,
    )?;
    selected_worker_backend(registry, &selected)
}

fn selected_worker_backend(registry: &AccountRegistry, selected: &Value) -> R<Option<BackendId>> {
    selected["accountId"]
        .as_str()
        .map(|id| {
            registry
                .resolve_session(id)
                .map(|binding| binding.backend)
                .map_err(|message| Fault::new("needs_account", message))
        })
        .transpose()
}

/// The capability check and the actual spawn both resolve on the execution host.
/// A named catalog row must start on its owning account. A lane's set_model
/// cannot change backends. Live-only stock models still need the child's RPC.
pub(super) fn worker_start(
    registry: &AccountRegistry,
    current: BackendId,
    request: &Value,
) -> R<super::windows::Acquire> {
    use super::windows::Acquire;
    if let Some(selector) = request["requestedModel"].as_str()
        && let Some(start) = explicit_worker(registry, selector, None)?.into_start()?
    {
        return Ok(start);
    }
    Ok(Acquire {
        backend: Some(role_worker_backend(
            registry,
            current,
            &request["workerRoute"],
        )?),
        ..Default::default()
    })
}

fn role_worker_backend(
    registry: &AccountRegistry,
    current: BackendId,
    route: &Value,
) -> R<BackendId> {
    // Only pin the backend for a role. The actual launch still ranks its
    // eligible siblings by quota and records the assignment exactly once.
    let selected = select_launch(registry, &worker_launch(route))?;
    Ok(selected_worker_backend(registry, &selected)?.unwrap_or(current))
}

enum ExplicitWorker<T> {
    Unlisted,
    Unavailable(Fault),
    Selected(T),
}

impl<T> ExplicitWorker<T> {
    fn into_start(self) -> R<Option<T>> {
        match self {
            Self::Unlisted => Ok(None),
            Self::Unavailable(error) => Err(error),
            Self::Selected(start) => Ok(Some(start)),
        }
    }
}

fn explicit_quota_error() -> Fault {
    failed("No eligible account has available quota for the requested model.")
}

/// Probe without recording an assignment. At lane creation the backend is
/// pinned and the rotation lock covers the final pick and its assignment.
fn explicit_worker(
    registry: &AccountRegistry,
    selector: &str,
    pinned: Option<BackendId>,
) -> R<ExplicitWorker<super::windows::Acquire>> {
    use crate::accounts::{AccountModelRef, AccountStatus};
    use crate::agent::BackendKind;

    let Some((provider, id)) = selector.split_once('/') else {
        return Ok(ExplicitWorker::Unlisted);
    };
    let mut accounts = registry.list().map_err(failed)?.accounts;
    let mut candidates = Vec::new();
    let mut matched = false;
    let mut unavailable = explicit_quota_error();
    for account in &mut accounts {
        // Rotation also considers implicit siblings. Keep only the requested
        // provider's route, even on an OMP profile offering the id twice.
        account.cached_models.retain(|model| {
            model.provider.eq_ignore_ascii_case(provider)
                && model.id.eq_ignore_ascii_case(id)
                && concrete_model(&model.id).is_some()
        });
        let Some(model) = account.cached_models.first() else {
            continue;
        };
        matched = true;
        if account.enabled
            && account.status == AccountStatus::NeedsAuth
            && pinned.is_none_or(|backend| backend == account.backend)
        {
            unavailable = failed(crate::usage::rotation::SIGN_IN_AGAIN);
        }
        if !account.enabled
            || account.status != AccountStatus::Ready
            || pinned.is_some_and(|backend| account.backend != backend)
            || !registry
                .resolve_session(&account.id)
                .is_ok_and(|binding| binding.backend == account.backend)
        {
            continue;
        }
        candidates.push((
            account.backend,
            AccountModelRef {
                account_id: account.id.clone(),
                model_id: model.id.clone(),
                sub_provider: model.sub_provider.clone().or_else(|| {
                    (account.backend == BackendId::Omp).then(|| model.provider.clone())
                }),
                speed: Default::default(),
                effort: None,
            },
        ));
    }
    if !matched {
        return Ok(ExplicitWorker::Unlisted);
    }
    let mut worker = WorkerPool {
        pinned,
        ..Default::default()
    };
    if let Some(ctx) = super::ctx_of(super::DESKTOP) {
        ctx.with(|pool| pool.worker_load(&mut worker));
    }
    let book = crate::usage::book_for_dir(registry.user_data());
    let strategy = registry
        .orchestration_get()
        .map_err(failed)?
        .config
        .rotation_strategy;
    // Prefer provider subscriptions, then stock profiles, then direct keys.
    // Keep all ids in the snapshot: a committed launch prunes the usage book
    // for removed accounts. Mask other routes only in this local copy.
    for kind in [
        BackendKind::ProviderCli,
        BackendKind::Omp,
        BackendKind::DirectApi,
    ] {
        let models: Vec<_> = candidates
            .iter()
            .filter(|(backend, _)| backend.kind() == kind)
            .map(|(_, model)| model)
            .collect();
        if models.is_empty() {
            continue;
        }
        for account in &mut accounts {
            account.enabled = models.iter().any(|m| m.account_id == account.id);
        }
        let attempt = worker.launch(&book, &accounts, &models, strategy, pinned.is_some());
        if let Err(crate::usage::rotation::SIGN_IN_AGAIN) = attempt {
            unavailable = failed(crate::usage::rotation::SIGN_IN_AGAIN);
        }
        if let Ok(choice) = attempt {
            let account = accounts
                .iter()
                .find(|a| a.id == choice.account_id && a.enabled)
                .ok_or_else(|| failed("Worker account changed"))?;
            let model = account
                .cached_models
                .first()
                .ok_or_else(|| failed("Worker model changed"))?;
            let name = format!("{}/{}", model.provider, model.id);
            return Ok(ExplicitWorker::Selected(super::windows::Acquire {
                backend: Some(account.backend),
                account_id: Some(choice.account_id),
                model_id: Some(choice.model_id),
                sub_provider: choice.sub_provider,
                worker_route: Some(json!({"requestedModel":name})),
                ..Default::default()
            }));
        }
    }
    // A catalog match alone is insufficient. Preserve binding failures when
    // no account could even enter quota selection.
    if candidates.is_empty() {
        return Err(unavailable);
    }
    Ok(ExplicitWorker::Unavailable(unavailable))
}

fn worker_launch(route: &Value) -> Value {
    let role = route["role"].as_str().unwrap_or("worker");
    json!({"fresh":true,"restoredAccount":{"role":role,"workerRoute":route}})
}

/// The authenticated peer supplies only a role hint. No caller tab, account, saved
/// session or rotation commit can come from the wire. Return only the backend.
pub(crate) fn paired_worker_backend(registry: &AccountRegistry, params: &Value) -> R<Value> {
    let invalid = || Fault::invalid_params("Invalid worker route");
    let route = params.get("workerRoute").ok_or_else(invalid)?;
    if !route.is_null() {
        let pool = worker_pool(route).ok_or_else(invalid)?;
        if !route["role"].is_string()
            || route["slot"]
                .as_u64()
                .is_none_or(|slot| slot > u32::MAX as u64)
            || (!route["nature"].is_null() && pool.nature.is_none())
        {
            return Err(invalid());
        }
    }
    let failed = || fault("backend_lookup_failed", "Worker runtime lookup failed");
    // A peer's fresh tab has no local opener or role. Only a supplied route
    // overrides the host's coordinator selection.
    let item = if route.is_null() {
        json!({"fresh":true})
    } else {
        worker_launch(route)
    };
    let (accounts, config) = registry.launch_snapshot().map_err(|_| failed())?;
    let selected = select_from_accounts(registry, &item, &accounts, &config, None, true)
        .map_err(|_| failed())?;
    let Some(id) = selected["accountId"].as_str() else {
        return Ok(Value::Null);
    };
    let account = accounts
        .iter()
        .find(|account| account.id == id)
        .ok_or_else(failed)?;
    Ok(json!(
        (account.enabled && account.status == crate::accounts::AccountStatus::Ready)
            .then_some(account.backend)
    ))
}

fn select_launch(registry: &AccountRegistry, item: &Value) -> R<Value> {
    let saved = &item["restoredAccount"];
    let handle = serde_json::from_value::<ResumeHandle>(item["resumeHandle"].clone()).ok();
    let recorded = saved["accountId"].as_str();
    // Only the local worker opener supplies a fresh account binding and
    // selector together. Recheck after worktree setup, before the lane starts.
    if item["fresh"] == true
        && item["agentOpened"] == true
        && handle.is_none()
        && recorded.is_some()
        && let Some(selector) = saved["workerRoute"]["requestedModel"].as_str()
    {
        let backend =
            serde_json::from_value(item["backend"].clone()).map_err(Fault::invalid_params)?;
        let start = explicit_worker(registry, selector, Some(backend))?
            .into_start()?
            .ok_or_else(|| failed("The requested worker model is no longer available."))?;
        return Ok(json!({"accountId":start.account_id,"model":start.model_id,
            "subProvider":start.sub_provider,"spawnRotation":"already_selected"}));
    }
    // A handle saved before turns carried their owner (a relaunch marker reopening a worker no layout row names):
    // its thread lives in the home of the account its journal names, never another one of the same backend.
    let owner = handle.as_ref().and_then(|handle| {
        handle.account_id().map(str::to_owned).or_else(|| {
            recorded
                .is_none()
                .then(|| journal_owner(registry, handle))?
        })
    });
    let owner = owner.as_deref();
    if owner.zip(recorded).is_some_and(|(id, saved)| id != saved) {
        return Err(failed("Resume handle belongs to another account"));
    }
    if let Some(id) = owner.or(recorded) {
        let mut selection = saved.clone();
        if let Some(map) = selection.as_object_mut() {
            map.remove("modelId");
        }
        selection["accountId"] = json!(id);
        let model = saved_model_with(saved, |alias| registry.claude_alias_model(id, alias));
        if model.is_none() && (saved["modelId"].is_string() || saved["model"].is_string()) {
            selection["subProvider"] = Value::Null;
        }
        selection["model"] = json!(model);
        return Ok(selection);
    }
    let accounts = registry.list().map_err(failed)?.accounts;
    let config = registry.orchestration_get().map_err(failed)?.config;
    select_from_accounts(registry, item, &accounts, &config, handle.as_ref(), false)
}

fn select_from_accounts(
    registry: &AccountRegistry,
    item: &Value,
    accounts: &[crate::accounts::RegisteredAccount],
    config: &crate::accounts::OrchestrationConfig,
    handle: Option<&ResumeHandle>,
    probe: bool,
) -> R<Value> {
    use crate::accounts::{AccountModelRef, AccountStatus};
    let saved = &item["restoredAccount"];
    let backend = serde_json::from_value::<BackendId>(item["backend"].clone()).ok();
    let route = &saved["workerRoute"];
    let routed = route.is_object() && item["fresh"] == true && handle.is_none();
    let role = saved["role"].as_str();
    let worker = role == Some("worker") || routed || item["parentSession"].is_object();
    let pinned = worker && backend.is_some() && item["fresh"] == true;
    let wanted = backend.unwrap_or(BackendId::Omp);
    let eligible = |account: &&crate::accounts::RegisteredAccount| {
        account.enabled && (!pinned || account.backend == wanted)
    };
    let options = super::rules::LaunchAccounts {
        routed,
        pinned,
        worker,
        saved: false,
        stock: wanted == BackendId::Omp,
        owner: false,
        role: role.is_some() && !item["botChat"].is_object(),
        existing: backend.is_some()
            || item["botChat"]["botChatSessionPath"].is_string()
            || (item["fresh"] != true && !worker),
    };
    let available = |r: &&AccountModelRef| {
        concrete_model(&r.model_id).is_some()
            && accounts
                .iter()
                .filter(eligible)
                .any(|a| a.id == r.account_id && a.status == AccountStatus::Ready)
    };
    let unavailable = |message: &str| {
        if probe {
            Ok(Value::Null)
        } else {
            Err(failed(message))
        }
    };
    let from_ref = |r: &AccountModelRef| json!({"accountId":r.account_id,"model":concrete_model(&r.model_id),"subProvider":r.sub_provider,"speed":r.speed,"effort":r.effort});
    for lookup in options.order() {
        let same = lookup == "sameBackend";
        if !same {
            let key = match lookup {
                "coordinator" | "pinnedCoordinator" => "defaultCoordinator",
                "routedWorker" => route["role"].as_str().unwrap_or("worker"),
                "role" => role.unwrap_or("worker"),
                _ => "worker",
            };
            let defaults = if key == "image" && config.role_models(key).next().is_none() {
                crate::agent::image_generation::launch_subscriptions(config, accounts)
            } else {
                Vec::new()
            };
            let models = config.role_models(key).chain(&defaults).collect::<Vec<_>>();
            if lookup == "routedWorker" && !models.is_empty() {
                let mut worker = worker_pool(route).ok_or_else(|| failed("Invalid worker role"))?;
                worker.pinned = backend;
                if let Some(ctx) = super::ctx_of(super::DESKTOP) {
                    ctx.with(|pool| pool.worker_load(&mut worker));
                }
                let choice = match worker.launch(
                    &crate::usage::book_for_dir(registry.user_data()),
                    accounts,
                    &models,
                    config.rotation_strategy,
                    !probe && item["tab"].is_string(),
                ) {
                    Ok(choice) => choice,
                    Err(message) => return unavailable(message),
                };
                let mut selected = from_ref(&choice);
                selected["spawnRotation"] = json!("already_selected");
                return Ok(selected);
            }
            if let Some(choice) = models.into_iter().find(available) {
                return Ok(from_ref(choice));
            }
            if key == "image" {
                return unavailable(crate::agent::image_generation::CHOOSE);
            }
            if !matches!(lookup, "coordinator" | "pinnedWorker" | "routedWorker") {
                continue;
            }
            if let Some(choice) = config.fallback.default_chain.iter().find(available) {
                return Ok(from_ref(choice));
            }
        }
        let coord = config.default_coordinator.as_ref();
        if let Some(account) = accounts
            .iter()
            .filter(eligible)
            .filter(|a| !same || a.backend == wanted)
            .min_by_key(|a| {
                (
                    a.status != AccountStatus::Ready,
                    coord.is_none_or(|r| r.account_id != a.id),
                )
            })
        {
            // A saved conversation without a recorded owner still gets its journal
            // model on wake, even when this account already has a catalog.
            if same {
                let model = saved_model_with(saved, |alias| {
                    registry.claude_alias_model(&account.id, alias)
                });
                if handle.is_some() || model.is_some() {
                    return Ok(
                        json!({"accountId":account.id,"model":model,"subProvider":model.as_ref().map(|_| &saved["subProvider"])}),
                    );
                }
            }
            let default = account
                .cached_models
                .iter()
                .find(|row| concrete_model(&row.id).is_some())
                .filter(|_| !same || account.backend != BackendId::Omp);
            return Ok(
                json!({"accountId":account.id,"model":default.map(|m|&m.id),"subProvider":default.and_then(|m|m.sub_provider.as_ref())}),
            );
        }
    }
    Ok(Value::Null)
}

pub(super) fn worker_pool(route: &Value) -> Option<WorkerPool> {
    let role = route
        .as_object()?
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("worker");
    crate::accounts::OrchestrationConfig::ROLES
        .iter()
        .any(|(key, _)| *key == role)
        .then(|| WorkerPool {
            role: role.into(),
            slot: route["slot"].as_u64().unwrap_or_default(),
            nature: serde_json::from_value(route["nature"].clone()).ok(),
            ..Default::default()
        })
}

impl Pool {
    pub(super) fn worker_load(&self, worker: &mut WorkerPool) {
        for entry in &self.entries {
            if entry.device.is_none()
                && !entry.hosted_view
                && (entry.busy() || entry.is_starting())
                && let Some(id) = &entry.account_id
            {
                *worker.load.entry(id.clone()).or_default() += 1;
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::pool) fn switch_candidate(ctx: &Ctx, id: &str, backend: BackendId) {
        let target = Choice::new(backend, "target".into(), None, None);
        let change = Change::reserve(ctx, 6, "held", target, None).unwrap();
        let mut candidate = Candidate {
            id: id.into(),
            lane: sidecar::local_lane(id).unwrap(),
            status: json!({"status":"ready"}),
            pending: Vec::new(),
            installed: false,
        };
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            entry.backend = Some(backend);
            change.install_candidate(entry, false, &candidate.status);
        });
        change.attach_candidate(&mut candidate);
    }

    #[test]
    fn home_owner_keeps_the_saved_model_before_any_catalog_is_ready() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity);
        let mut handle = ResumeHandle::new(backend, "home");
        handle.set_account_id("agy");
        let item = json!({"resumeHandle":handle, "backend":backend,
            "restoredAccount":{"modelId":"@default","model":"google/gemini-4-neon"}});
        let selected = select_launch(&registry, &item).unwrap();
        assert_eq!(selected["accountId"], "agy");
        assert_eq!(selected["model"], "google/gemini-4-neon");
        assert_eq!(saved_model(&json!({"modelId":"@default"})), None);
    }

    #[test]
    fn legacy_claude_tab_uses_the_account_alias_even_when_it_is_not_first() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::ClaudeCode);
        std::fs::write(registry.accounts_file(), json!({"version":2,"revision":0,"accounts":[{
            "id":"claude","kind":"provider_cli","backend":backend,"label":"Claude Code","enabled":true,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"claude_code/fixture","env_var":"CLAUDE_CONFIG_DIR"},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,"modelsSource":"live",
            "cachedModels":[{"id":"sonnet","name":"Sonnet","provider":"anthropic"},
                {"id":"opus","name":"Opus","provider":"anthropic","aliases":["default"]}]
        }]}).to_string()).unwrap();
        let mut item =
            json!({"backend":backend,"restoredAccount":{"accountId":"claude","modelId":"default"}});
        assert_eq!(select_launch(&registry, &item).unwrap()["model"], "opus");
        item["restoredAccount"]["model"] = json!("sonnet");
        assert_eq!(select_launch(&registry, &item).unwrap()["model"], "sonnet");
    }

    fn codex_account(id: &str) -> Value {
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        json!({"id":id,"kind":"provider_cli","backend":backend,"label":"Codex CLI","enabled":true,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":format!("codex/{id}"),"env_var":"CODEX_HOME"},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1})
    }

    fn explicit_accounts(dir: &std::path::Path, ids: &[&str]) -> std::sync::Arc<AccountRegistry> {
        let registry = crate::accounts::registry_for_dir(dir);
        let accounts: Vec<_> = ids
            .iter()
            .map(|id| {
                let mut row = codex_account(id);
                row["modelsSource"] = json!("live");
                row["cachedModels"] =
                    json!([{"id":"gpt-test","provider":"openai-codex","name":"Test"}]);
                match *id {
                    "claude" => {
                        row["backend"] = json!(BackendId::ProviderCli(
                            crate::agent::ProviderCliKind::ClaudeCode
                        ));
                        row["label"] = json!("Claude Code");
                        row["storageSpec"] = json!({"kind":"managed_cli_home","isolated":true,
                            "relative_dir":"claude_code/fixture","env_var":"CLAUDE_CONFIG_DIR"});
                        row["cachedModels"] =
                            json!([{"id":"claude-opus-5-6","name":"Opus","provider":"anthropic"}]);
                    }
                    "two-models" => {
                        let extra =
                            json!({"id":"gpt-extra","provider":"openai-codex","name":"Extra"});
                        row["cachedModels"].as_array_mut().unwrap().push(extra);
                    }
                    "broken" => row["storageSpec"]["relative_dir"] = json!("codex/broken/home"),
                    "key" => {
                        row["kind"] = json!("direct_api");
                        row["backend"] = json!(BackendId::DirectApi(DirectApiProvider::OpenAi));
                        row["storageSpec"] =
                            json!({"kind":"encrypted_secret","secret_ref":"fixture"});
                    }
                    "other" => row["cachedModels"][0]["provider"] = json!("other"),
                    _ => {}
                }
                row
            })
            .collect();
        std::fs::write(
            registry.accounts_file(),
            json!({"version":2,"revision":1,"accounts":accounts}).to_string(),
        )
        .unwrap();
        registry
    }

    #[test]
    fn explicit_model_skips_an_unresolvable_isolated_home() {
        let dir = tempfile::tempdir().unwrap();
        let broken_home = |path: &std::path::Path, ids: &[&str]| {
            let registry = explicit_accounts(path, ids);
            std::fs::create_dir_all(path.join("accounts/codex")).unwrap();
            std::fs::write(path.join("accounts/codex/broken"), "not a directory").unwrap();
            registry
        };
        let registry = broken_home(dir.path(), &["broken", "valid"]);
        assert_eq!(registry.list().unwrap().accounts[0].id, "broken");
        assert!(registry.resolve_session("broken").is_err());
        let request = json!({"requestedModel":"openai-codex/gpt-test"});
        let start = worker_start(&registry, BackendId::Omp, &request).unwrap();
        assert_eq!(start.account_id.as_deref(), Some("valid"));

        let only = tempfile::tempdir().unwrap();
        let registry = broken_home(only.path(), &["broken"]);
        assert!(local_worker_backend(&registry, BackendId::Omp, &request).is_err());
    }

    #[test]
    fn explicit_model_prefers_available_subscriptions_and_respects_cooldowns() {
        let dir = tempfile::tempdir().unwrap();
        let registry = explicit_accounts(dir.path(), &["key", "other", "first", "second"]);
        let book = crate::usage::book_for_dir(dir.path());
        let until = crate::clock::now_ms() + 60_000;
        let request = json!({"requestedModel":"openai-codex/gpt-test"});
        let probe = || local_worker_backend(&registry, BackendId::Omp, &request);
        let start = || worker_start(&registry, BackendId::Omp, &request);
        let reading = |used: f64, at| {
            book.record_window(
                "first",
                "codex",
                crate::usage::UsageSource::CodexRateLimits,
                serde_json::from_value(json!({
                    "id":"5h","kind":"five_hour","used":used,"resetsAtMs":until
                }))
                .unwrap(),
                at,
            );
        };
        reading(1.0, crate::clock::now_ms());
        book.cool_down("first", "codex", until);
        let second = start().unwrap();
        assert_eq!(second.account_id.as_deref(), Some("second"));
        assert_eq!(probe().unwrap(), second.backend);
        book.cool_down("second", "codex", until);
        let key = start().unwrap();
        assert_eq!(key.account_id.as_deref(), Some("key"));
        assert_eq!(probe().unwrap(), key.backend);
        book.cool_down("key", "openai", until);
        assert!(start().is_err());
        assert_eq!(probe().unwrap(), None);
        reading(0.1, crate::clock::now_ms() + 1);
        assert_eq!(probe().unwrap(), second.backend);
        let recovered = start().unwrap();
        assert_eq!(recovered.account_id.as_deref(), Some("first"));
        assert!(book.assignments_snapshot().is_empty());
        let item = json!({"fresh":true,"agentOpened":true,"backend":recovered.backend,
            "restoredAccount":{"accountId":recovered.account_id,"model":recovered.model_id,
                "workerRoute":recovered.worker_route}});
        let selected = select_launch(&registry, &item).unwrap();
        assert_eq!(selected["accountId"], "first");
        assert_eq!(selected["spawnRotation"], "already_selected");
        assert_eq!(book.assignments_snapshot().len(), 1);
    }

    #[test]
    fn explicit_model_launch_keeps_the_preflight_backend_and_skips_lane_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let registry = explicit_accounts(dir.path(), &["first", "second", "key"]);
        let start = worker_start(
            &registry,
            BackendId::Omp,
            &json!({"requestedModel":"OPENAI-CODEX/GPT-TEST"}),
        )
        .unwrap();
        let item = json!({"tab":"child","fresh":true,"agentOpened":true,"backend":start.backend,
            "restoredAccount":{"accountId":start.account_id,"model":start.model_id,"workerRoute":start.worker_route}});
        let book = crate::usage::book_for_dir(dir.path());
        assert!(book.assignments_snapshot().is_empty());
        book.record_assignment("key", crate::clock::now_ms());
        let selected = select_launch(&registry, &item).unwrap();
        assert_eq!(selected["spawnRotation"], "already_selected");
        assert_eq!(
            item["restoredAccount"]["workerRoute"]["requestedModel"],
            "openai-codex/gpt-test"
        );
        assert_eq!(selected["accountId"], "first");
        assert!(book.assignments_snapshot().contains_key("first"));
        assert!(book.assignments_snapshot().contains_key("key"));
        // The next launch takes the least recently assigned sibling even
        // before any account reaches a limit.
        assert_eq!(
            select_launch(&registry, &item).unwrap()["accountId"],
            "second"
        );
        let until = crate::clock::now_ms() + 60_000;
        book.cool_down("first", "codex", until);
        assert_eq!(
            select_launch(&registry, &item).unwrap()["accountId"],
            "second"
        );
        book.cool_down("second", "codex", until);
        assert!(select_launch(&registry, &item).is_err());
    }

    #[test]
    fn explicit_worker_starts_on_the_catalog_account_even_with_a_codex_pool() {
        use crate::agent::ProviderCliKind::{Antigravity, ClaudeCode, Codex};
        let dir = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(dir.path());
        let mut codex = codex_account("codex");
        codex["modelsSource"] = json!("live");
        codex["cachedModels"] =
            json!([{"provider":"openai-codex","id":"gpt-6.3-astra","name":"GPT"}]);
        let claude = json!({
            "id":"claude","kind":"provider_cli","backend":BackendId::ProviderCli(ClaudeCode),
            "label":"Claude Code","enabled":true,"status":{"state":"ready"},
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"claude_code/claude","env_var":"CLAUDE_CONFIG_DIR"},
            "createdAtMs":1,"updatedAtMs":1,"modelsSource":"live",
            "cachedModels":[{"id":"claude-fable-5-2","name":"Fable","provider":"anthropic"}]
        });
        let mut expired = claude.clone();
        expired["id"] = json!("expired");
        expired["storageSpec"]["relative_dir"] = json!("claude_code/expired");
        expired["status"] = json!({"state":"needs_auth"});
        let mut agy = codex_account("agy");
        agy["backend"] = json!(BackendId::ProviderCli(Antigravity));
        agy["storageSpec"] = json!({"kind":"managed_cli_home","isolated":true,
            "relative_dir":"antigravity/agy","env_var":"ANTIGRAVITY_GEMINI_DIR"});
        agy["cachedModels"] = json!([{"provider":"google","id":"gemini-4-neon","name":"Gemini"}]);
        let omp = json!({
            "id":"omp","kind":"omp","backend":BackendId::Omp,"label":"OMP","enabled":true,
            "storageSpec":{"kind":"omp_profile","isolated":true,"relative_dir":"omp/fixture"},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,"modelsSource":"live",
            "cachedModels":[{"id":"model","provider":"custom","name":"Custom"}]
        });
        std::fs::write(
            registry.accounts_file(),
            json!({
                "version":2,"revision":1,"accounts":[codex,expired,claude,agy,omp]
            })
            .to_string(),
        )
        .unwrap();
        assert!(
            registry
                .orchestration_update(
                    serde_json::from_value(json!({
                        "worker":{"accountId":"codex","modelId":"gpt-6.3-astra"}
                    }))
                    .unwrap()
                )
                .ok
        );
        let current = BackendId::ProviderCli(Antigravity);
        let role = worker_start(
            &registry,
            current,
            &json!({"workerRoute":{"role":"worker","slot":0}}),
        )
        .unwrap();
        assert_eq!(role.backend, Some(BackendId::ProviderCli(Codex)));
        assert!(role.account_id.is_none() && role.model_id.is_none());
        let api = registry
            .add_api(crate::accounts::AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::OpenRouter),
                label: "router".into(),
                api_key: "test-router".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        let router = &api.cached_models[0];
        for (provider, model, account, backend, sub) in [
            (
                "anthropic",
                "claude-fable-5-2",
                "claude",
                BackendId::ProviderCli(ClaudeCode),
                None,
            ),
            (
                "openai-codex",
                "gpt-6.3-astra",
                "codex",
                BackendId::ProviderCli(Codex),
                None,
            ),
            ("google", "gemini-4-neon", "agy", current, None),
            ("custom", "model", "omp", BackendId::Omp, Some("custom")),
            (
                router.provider.as_str(),
                router.id.as_str(),
                api.id.as_str(),
                api.backend,
                router.sub_provider.as_deref(),
            ),
        ] {
            let request = json!({"requestedModel":format!("{provider}/{model}")});
            let start = worker_start(&registry, current, &request).unwrap();
            assert_eq!(start.backend, Some(backend), "{request}");
            assert_eq!(start.account_id.as_deref(), Some(account));
            assert_eq!(start.model_id.as_deref(), Some(model));
            assert_eq!(start.sub_provider.as_deref(), sub);
            assert_eq!(registry.resolve_session(account).unwrap().backend, backend);
        }
    }

    /// #609: a worker reopened from its relaunch marker (no layout row names its account) with a handle saved before
    /// turns carried their owner started on the first Codex account, whose home has no such thread ("no rollout found
    /// for thread id"), and the cut-off turn never went on.
    #[test]
    fn an_ownerless_handle_reopens_on_the_account_its_journal_names() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        std::fs::write(
            registry.accounts_file(),
            json!({"version":2,"revision":0,"accounts":[codex_account("codex_a"), codex_account("codex_b")]})
                .to_string(),
        )
        .unwrap();
        let handle = ResumeHandle::new(backend, "thread-b");
        let journal = handle.journal_id().unwrap();
        let journals = profile.path().join("agent-journals");
        std::fs::create_dir_all(&journals).unwrap();
        let header = |owner: &str, native: &str| {
            json!({"type":"header","version":crate::agent::journal::JOURNAL_FORMAT_VERSION,
                "journalId":journal,"backend":backend,"cwd":"/w",
                "metadata":{"accountId":owner,"catalogNativeId":native},"createdAtMs":1})
            .to_string()
                + "\n"
        };
        let path = journals.join(format!("{journal}.jsonl"));
        std::fs::write(&path, header("codex_b", "thread-b")).unwrap();
        let item = json!({"backend":backend,"resumeHandle":handle,"cwd":"/w"});
        assert_eq!(
            select_launch(&registry, &item).unwrap()["accountId"],
            "codex_b"
        );
        // A layout's recorded owner still decides, and a journal of another thread or a removed account proves nothing.
        let saved = json!({"backend":backend,"resumeHandle":handle,"restoredAccount":{"accountId":"codex_a"}});
        assert_eq!(
            select_launch(&registry, &saved).unwrap()["accountId"],
            "codex_a"
        );
        std::fs::write(&path, header("codex_b", "thread-other")).unwrap();
        assert_eq!(
            select_launch(&registry, &item).unwrap()["accountId"],
            "codex_a"
        );
        std::fs::write(&path, header("codex_gone", "thread-b")).unwrap();
        assert_eq!(
            select_launch(&registry, &item).unwrap()["accountId"],
            "codex_a"
        );
    }

    #[tokio::test]
    async fn an_incomplete_ready_event_preserves_the_model_even_on_account_rotation() {
        let profile = tempfile::tempdir().unwrap();
        let owner = crate::hub::Local {
            ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
            push: |_, _| {},
        };
        crate::hub::open_local(&super::super::KIND, 592, &json!({}), owner).unwrap();
        let ctx = super::super::ctx_of(592).unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let backend = BackendId::DirectApi(DirectApiProvider::Google);
        let account = registry
            .add_api(crate::accounts::AddApiRequest {
                backend,
                label: "second".into(),
                api_key: "test-second".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        ctx.with(|pool| {
            pool.accounts_override = Some(registry.clone());
            let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
            entry.cwd = Some("/bot".into());
            entry.page.lane = Some("active".into());
            entry.backend = Some(backend);
            entry.account_id = Some("first".into());
            entry.model_id = Some("gemini-4-neon".into());
            entry.sub_provider = Some("google".into());
            pool.entries.push(entry);
        });
        let binding = registry.resolve_session(&account.id).unwrap();
        assert_eq!(
            ctx.selection_fallback("held", &binding, &registry, "@default"),
            Some((account.cached_models[0].id.clone(), None))
        );
        for model in [
            Value::Null,
            json!("@default"),
            json!(""),
            json!("Default Model"),
            json!("google/@DEFAULT"),
        ] {
            let event = LaneEvent {
                name: "sidecar.agentBackend".into(),
                bin: None,
                data: json!({"backend":backend,"accountId":account.id,"model":model}),
            };
            feed_desktop(&ctx, "held", "active", &event).await.unwrap();
            ctx.with(|pool| {
                let entry = &pool.entries[0];
                assert_eq!(entry.account_id.as_ref(), Some(&account.id));
                assert_eq!(entry.model_id.as_deref(), Some("gemini-4-neon"));
                assert_eq!(entry.sub_provider.as_deref(), Some("google"));
                assert_eq!(pool.tab_status(entry, "/bot")["modelId"], "gemini-4-neon");
            });
        }
    }

    #[test]
    fn paired_worker_backend_does_not_repair_corrupt_documents() {
        for file in ["accounts.json", "orchestration.json"] {
            let profile = tempfile::tempdir().unwrap();
            let registry = crate::accounts::registry_for_dir(profile.path());
            let path = profile.path().join(file);
            std::fs::write(&path, "{").unwrap();
            let params = json!({"workerRoute":{"role":"review","slot":0}});
            let result = paired_worker_backend(&registry, &params);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "{", "{file}");
            assert_eq!(std::fs::read_dir(profile.path()).unwrap().count(), 1);
            assert_eq!(result.unwrap_err().code, "backend_lookup_failed");
        }
    }

    #[test]
    fn paired_worker_backend_does_not_refresh_a_loaded_codex_catalog() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let home = profile.path().join("accounts/codex/test");
        std::fs::create_dir_all(&home).unwrap();
        let mut account = codex_account("test");
        account["modelsSource"] = json!("fallback");
        std::fs::write(
            registry.accounts_file(),
            json!({"version":2,"revision":1,"accounts":[account]}).to_string(),
        )
        .unwrap();
        let cache = |tier: &str| {
            std::fs::write(home.join("models_cache.json"), json!({"models":[{
                "slug":"model","display_name":"Model","visibility":"list","service_tiers":[{"id":tier}]
            }]}).to_string()).unwrap()
        };
        cache("priority");
        let params = json!({"workerRoute":{"role":"image","slot":0}});
        assert_eq!(
            paired_worker_backend(&registry, &params).unwrap(),
            account["backend"]
        );
        assert!(
            !registry
                .accounts_file()
                .with_added_extension("bak")
                .exists()
        );
        let before = registry.list().unwrap().accounts.remove(0);
        cache("ultrafast");
        assert_eq!(
            paired_worker_backend(&registry, &params).unwrap(),
            json!(before.backend)
        );
        assert_eq!(
            registry.get_account("test").unwrap().cached_models,
            before.cached_models
        );
    }

    #[test]
    fn paired_worker_backend_does_not_prune_usage() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let [first, ..] = super::super::turn::worker_pool_accounts(&registry);
        let book = crate::usage::book_for_dir(profile.path());
        let now = crate::clock::now_ms();
        book.record_assignment("other", now);
        book.cool_down("other", "google", now + 60_000);
        let assignments = book.assignments_snapshot();
        let cooldowns = book.active_cooldowns(now);
        let params = json!({"workerRoute":{"role":"review","slot":0}});
        assert_eq!(
            paired_worker_backend(&registry, &params).unwrap(),
            json!(first.backend)
        );
        assert_eq!(book.assignments_snapshot(), assignments);
        assert_eq!(book.active_cooldowns(now), cooldowns);
    }

    #[test]
    fn paired_worker_backend_without_a_route_matches_a_fresh_host_launch() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let [worker, _, coordinator] = super::super::turn::worker_pool_accounts(&registry);
        let config = json!({
            "worker":{"accountId":worker.id,"modelId":worker.cached_models[0].id},
            "defaultCoordinator":{"accountId":coordinator.id,"modelId":coordinator.cached_models[0].id}
        });
        assert!(
            registry
                .orchestration_update(serde_json::from_value(config).unwrap())
                .ok
        );
        let launch = select_launch(&registry, &json!({"fresh":true})).unwrap();
        assert_eq!(launch["accountId"], coordinator.id);
        assert_eq!(
            paired_worker_backend(&registry, &json!({"workerRoute":null})).unwrap(),
            json!(coordinator.backend)
        );
    }

    #[test]
    fn paired_worker_backend_distinguishes_an_empty_registry_from_a_read_error() {
        let profile = tempfile::tempdir().unwrap();
        let empty = crate::accounts::registry_for_dir(&profile.path().join("empty"));
        std::fs::create_dir(profile.path().join("accounts.json")).unwrap();
        let unreadable = crate::accounts::registry_for_dir(profile.path());
        for role in ["review", "worker", "image"] {
            let params = json!({"workerRoute":{"role":role,"slot":0}});
            assert_eq!(paired_worker_backend(&empty, &params).unwrap(), Value::Null);
            let error = paired_worker_backend(&unreadable, &params).unwrap_err();
            assert_eq!(error.code, "backend_lookup_failed");
        }
    }

    #[test]
    fn paired_worker_backend_without_image_candidates_is_null_but_launch_requires_a_choice() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let params = json!({"workerRoute":{"role":"image","slot":0}});
        let launch = worker_launch(&params["workerRoute"]);
        assert_eq!(
            select_launch(&registry, &launch).unwrap_err().message,
            crate::agent::image_generation::CHOOSE
        );
        assert_eq!(
            paired_worker_backend(&registry, &params).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn local_review_probe_distinguishes_cooldown_from_lookup_failure() {
        use crate::agent::ProviderCliKind::{ClaudeCode, Codex};
        let profile = tempfile::tempdir().unwrap();
        let registry = explicit_accounts(profile.path(), &["codex", "claude"]);
        let current = BackendId::ProviderCli(Codex);
        let review = BackendId::ProviderCli(ClaudeCode);
        let config = serde_json::from_value(json!({
            "worker":{"accountId":"codex","modelId":"gpt-test"},
            "review":{"accountId":"claude","modelId":"claude-opus-5-6"}
        }))
        .unwrap();
        assert!(registry.orchestration_update(config).ok);
        let request = json!({"workerRoute":{"role":"review","slot":0}});
        let probe = |request: &Value| local_worker_backend(&registry, current, request);
        assert_eq!(probe(&request).unwrap(), Some(review));
        let mut explicit = request.clone();
        explicit["requestedModel"] = json!("other/live-only");
        assert_eq!(probe(&explicit).unwrap(), Some(review));
        let book = crate::usage::book_for_dir(profile.path());
        book.cool_down(
            "claude",
            review.canonical_name(),
            crate::clock::now_ms() + 60_000,
        );
        assert_eq!(
            probe(&json!({"workerRoute":{"role":"worker","slot":0}})).unwrap(),
            Some(current)
        );
        assert!(worker_start(&registry, current, &request).is_err());
        assert_eq!(probe(&request).unwrap(), None);
        let broken = tempfile::tempdir().unwrap();
        let unreadable = crate::accounts::registry_for_dir(broken.path());
        std::fs::create_dir(unreadable.accounts_file()).unwrap();
        assert!(local_worker_backend(&unreadable, current, &request).is_err());
        explicit["requestedModel"] = json!("openai-codex/gpt-test");
        assert_eq!(probe(&explicit).unwrap(), Some(current));
        assert!(local_worker_backend(&unreadable, current, &explicit).is_err());
        // A live-only selector still follows the role for the child's RPC.
        explicit["requestedModel"] = json!("other/live-only");
        assert!(probe(&explicit).is_err());
        assert!(book.assignments_snapshot().is_empty());
    }

    #[test]
    fn paired_worker_backend_uses_host_role_and_returns_only_the_runtime() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let params =
            json!({"workerRoute":{"role":"review","slot":0},"tab":"ignored","accountId":"ignored"});
        let probe = || paired_worker_backend(&registry, &params).unwrap();
        assert_eq!(probe(), Value::Null);
        let [first, sibling, other] = super::super::turn::worker_pool_accounts(&registry);
        let book = crate::usage::book_for_dir(profile.path());
        let until = crate::clock::now_ms() + 60_000;
        assert_eq!(probe(), json!(first.backend));
        assert!(book.assignments_snapshot().is_empty());
        book.cool_down(&first.id, "google", until);
        book.cool_down(&sibling.id, "google", until);
        assert_eq!(probe(), json!(other.backend));
        book.cool_down(&other.id, "openai", until);
        assert_eq!(probe(), Value::Null);
        assert!(
            paired_worker_backend(&registry, &json!({"workerRoute":{"role":"bogus","slot":0}}))
                .is_err()
        );
    }

    #[test]
    fn worker_pool_spawn_skips_revoked_logins_until_signed_in_again() {
        use crate::usage::rotation::{self, Request};
        let profile = tempfile::tempdir().unwrap();
        let registry = explicit_accounts(profile.path(), &["first", "second", "claude"]);
        let config = serde_json::from_value(json!({
            "worker":{"accountId":"first","modelId":"gpt-test"},
            "roleAlternates":{"worker":[{"accountId":"claude","modelId":"claude-opus-5-6"}]},
            "rotationStrategy":"drain"
        }))
        .unwrap();
        assert!(registry.orchestration_update(config).ok);
        let reject = |account: &str, error: Value| {
            rotation::record_rejection(
                &registry,
                &Request {
                    account_id: account.into(),
                    error: Some(error),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let launch = || {
            select_launch(
                &registry,
                &worker_launch(&json!({"role":"worker","slot":0})),
            )
        };
        assert_eq!(launch().unwrap()["accountId"], "first");
        reject("first", json!({"message":super::super::turn::REVOKED}));
        assert_eq!(launch().unwrap()["accountId"], "second");
        let request = json!({"requestedModel":"openai-codex/gpt-test"});
        assert_eq!(
            worker_start(&registry, BackendId::Omp, &request)
                .unwrap()
                .account_id
                .as_deref(),
            Some("second")
        );
        reject("second", json!({"code":401}));
        assert!(
            worker_start(&registry, BackendId::Omp, &request)
                .err()
                .unwrap()
                .message
                .contains("sign in again")
        );
        let saved = json!({"restoredAccount":{"accountId":"first","model":"gpt-test"}});
        assert_eq!(
            select_launch(&registry, &saved).unwrap()["accountId"],
            "first"
        );
        assert_eq!(launch().unwrap()["accountId"], "claude");
        reject("claude", json!({"message":"Authentication failed"}));
        let error = launch().unwrap_err();
        assert!(error.message.contains("sign in again"), "{}", error.message);
        assert!(registry.record_sign_in("first", true));
        assert_eq!(launch().unwrap()["accountId"], "first");
        assert!(
            crate::usage::book_for_dir(profile.path())
                .active_cooldowns(0)
                .is_empty()
        );
    }

    #[test]
    fn worker_pool_spawn_counts_ready_siblings_and_drops_a_spent_group() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let [first, sibling, other] = super::super::turn::worker_pool_accounts(&registry);
        let book = crate::usage::book_for_dir(profile.path());
        let until = crate::clock::now_ms() + 60_000;
        book.cool_down(&first.id, "google", until);
        let launch = || {
            select_launch(
                &registry,
                &json!({
                    "fresh":true, "restoredAccount":{"workerRoute":{"role":"review","slot":0}}
                }),
            )
            .unwrap()
        };
        assert_eq!(launch()["accountId"], sibling.id);
        book.cool_down(&sibling.id, "google", until);
        assert_eq!(launch()["accountId"], other.id);
        let pinned = json!({"fresh":true,"backend":first.backend,
            "restoredAccount":{"workerRoute":{"role":"review","slot":0}}});
        assert!(select_launch(&registry, &pinned).is_err());
    }

    #[test]
    fn worker_pool_does_not_revisit_a_provider_after_its_reading_recovers() {
        use crate::usage::rotation::{self, Request, RotationPhase};
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let [first, sibling, other] = super::super::turn::worker_pool_accounts(&registry);
        let request = Request {
            account_id: other.id.clone(),
            model: Some(other.cached_models[0].id.clone()),
            exclude_account_ids: vec![first.id],
            phase: Some(RotationPhase::Error),
            ..Default::default()
        };
        let worker = worker_pool(&json!({"role":"review"})).unwrap();
        let decide = |pool: Option<&WorkerPool>| {
            rotation::registered_for_worker(&registry, &request, pool).unwrap()
        };
        assert_eq!(decide(None)["action"], "stop");
        let pinned = WorkerPool {
            pinned: Some(other.backend),
            ..worker.clone()
        };
        assert_eq!(decide(Some(&pinned))["action"], "stop");
        assert_eq!(decide(Some(&worker))["accountId"], sibling.id);
        let worker = WorkerPool {
            tried_providers: vec!["google".into()],
            ..worker
        };
        assert_eq!(decide(Some(&worker))["action"], "stop");
    }

    #[test]
    fn unknown_model_key_tries_siblings_then_only_enabled_choices_once_per_model() {
        use crate::usage::rotation::{self, Request, RotationPhase, TriedRoute};
        let profile = tempfile::tempdir().unwrap();
        let registry = explicit_accounts(profile.path(), &["two-models", "sibling"]);
        let config = json!({
            "fallback":{"enabled":true, "triggers":["unavailable"],
                "defaultChain":[{"accountId":"two-models", "modelId":"gpt-extra"}],
                "roleChains":{"review":[{"accountId":"sibling", "modelId":"retired"}]}}
        });
        assert!(
            registry
                .orchestration_update(serde_json::from_value(config).unwrap())
                .ok
        );
        let tried = |account: &str, model: &str| TriedRoute {
            account_id: account.into(),
            provider: None,
            model: Some(model.into()),
        };
        let mut request = Request {
            account_id: "two-models".into(),
            model: Some("gpt-test".into()),
            phase: Some(RotationPhase::Unavailable),
            exclude_routes: vec![tried("two-models", "gpt-test")],
            ..Default::default()
        };
        let decide = |request: &Request, worker: Option<&WorkerPool>| {
            rotation::registered_for_worker(&registry, request, worker).unwrap()
        };
        assert_eq!(decide(&request, None)["accountId"], "sibling");
        request.exclude_routes.push(tried("sibling", "gpt-test"));
        let next = decide(&request, None);
        assert_eq!(next["accountId"], "two-models");
        assert_eq!(next["modelId"], "gpt-extra");
        let pool = worker_pool(&json!({"role":"review"})).unwrap();
        assert_eq!(decide(&request, Some(&pool))["action"], "stop");
        request
            .exclude_routes
            .push(tried("two-models", "gpt-extra"));
        assert_eq!(decide(&request, None)["action"], "stop");
        request.phase = Some(RotationPhase::Error);
        assert_eq!(decide(&request, None)["action"], "stop");
    }

    #[test]
    fn worker_pool_image_requires_an_explicit_entry_for_each_metered_sibling() {
        use crate::usage::rotation::{self, Request};
        let profile = tempfile::tempdir().unwrap();
        let reg = crate::accounts::registry_for_dir(profile.path());
        let [first, sibling] = super::super::turn::quota_accounts(&reg);
        let model = &first.cached_models[0].id;
        let route = json!({"role":"image","slot":0});
        let launch = || {
            select_launch(
                &reg,
                &json!({
                    "fresh":true,"restoredAccount":{"workerRoute":route}
                }),
            )
        };
        let request = Request {
            account_id: first.id.clone(),
            model: Some(model.clone()),
            ..Default::default()
        };
        let decide = || {
            rotation::registered_for_worker(&reg, &request, worker_pool(&route).as_ref()).unwrap()
        };
        let mut config = json!({"image":{"accountId":first.id,"modelId":model}});
        assert!(
            reg.orchestration_update(serde_json::from_value(config.clone()).unwrap())
                .ok
        );
        crate::usage::book_for_dir(profile.path()).cool_down(
            &first.id,
            "google",
            crate::clock::now_ms() + 60_000,
        );
        assert!(launch().is_err());
        assert_eq!(decide()["action"], "stop");
        config["roleAlternates"] = json!({"image":[{"accountId":sibling.id,"modelId":model}]});
        assert!(
            reg.orchestration_update(serde_json::from_value(config).unwrap())
                .ok
        );
        let selected = launch().unwrap();
        assert_eq!(selected["accountId"], sibling.id);
        assert_eq!(selected["spawnRotation"], "already_selected");
        assert_eq!(decide()["accountId"], sibling.id);
    }

    #[test]
    fn image_role_rotates_by_slot_and_skips_an_account_on_cooldown() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let add = |provider, model: &str| {
            let account = registry
                .add_api(crate::accounts::AddApiRequest {
                    backend: BackendId::DirectApi(provider),
                    label: model.into(),
                    api_key: "test-image".into(),
                    custom_base_url: None,
                })
                .account
                .unwrap();
            json!({"accountId":account.id,"modelId":model})
        };
        let first = add(DirectApiProvider::Google, "gemini-4-neon");
        let second = add(DirectApiProvider::OpenAi, "gpt-6.3-astra");
        // Even a valid general fallback must not authorize a paid image session.
        let fallback =
            serde_json::from_value(json!({"fallback":{"defaultChain":[first]}})).unwrap();
        assert!(registry.orchestration_update(fallback).ok);
        assert!(
            select_launch(
                &registry,
                &json!({
                    "fresh":true, "restoredAccount":{"workerRoute":{"role":"image","slot":0}}
                })
            )
            .is_err()
        );
        let config = serde_json::from_value(json!({
            "image": first, "roleAlternates": {"image": [second]}
        }))
        .unwrap();
        assert!(registry.orchestration_update(config).ok);
        let launch = |slot: u64| {
            select_launch(
                &registry,
                &json!({
                    "fresh":true, "restoredAccount":{"workerRoute":{"role":"image","slot":slot}}
                }),
            )
            .unwrap()
        };
        assert_eq!(launch(0)["model"], first["modelId"]);
        assert_eq!(launch(1)["model"], second["modelId"]);
        assert_eq!(launch(2)["model"], first["modelId"]);

        let usage = crate::usage::book_for_dir(profile.path());
        usage.cool_down(
            first["accountId"].as_str().unwrap(),
            "google",
            crate::clock::now_ms() + 60_000,
        );
        assert_eq!(launch(0)["accountId"], second["accountId"]);
    }

    #[test]
    fn a_new_desktop_selects_a_registered_backend_and_never_redirects_a_pinned_worker() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let fresh = json!({"fresh":true});
        assert!(select_launch(&registry, &fresh).unwrap().is_null());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        let account = registry
            .add_api(crate::accounts::AddApiRequest {
                backend,
                label: "Test".into(),
                api_key: "sk-ant-test-selection-123456".into(),
                custom_base_url: None,
            })
            .account
            .unwrap();
        let chosen = select_launch(&registry, &fresh).unwrap();
        assert_eq!(chosen["accountId"], account.id);
        assert_eq!(
            registry.resolve_session(&account.id).unwrap().backend,
            backend
        );
        let worker = json!({"fresh":true,"backend":{"kind":"provider_cli","provider":"codex"},"restoredAccount":{"role":"worker"}});
        assert!(select_launch(&registry, &worker).unwrap().is_null());
    }

    #[tokio::test]
    async fn switched_home_keeps_the_tab_and_children_when_the_cli_confirms_its_id() {
        let (_dir, ctx) = super::super::desktop_resume::test_desktop();
        let pending = "momo-pending-next";
        ctx.with(|pool| {
            for (seq, id) in [(2, "local"), (3, "remote")] {
                pool.entries.push(Entry::new(
                    seq,
                    id.into(),
                    1,
                    "agent".into(),
                    "ready".into(),
                ));
            }
            for id in ["local", "remote"] {
                let child = pool.entry_mut(id).unwrap();
                child.opened_by_session = Some("old".into());
                child.opened_by = Some("held".into());
            }
            pool.entry_mut("remote").unwrap().opened_by_device = Some("other".into());
            rebind_children(pool, "held", "old", pending);
            assert_eq!(
                pool.entry("local").unwrap().opened_by_session.as_deref(),
                Some(pending)
            );
        });
        ctx.register_session_file("held", pending).await.unwrap();
        ctx.register_session_file("held", "confirmed")
            .await
            .unwrap();
        ctx.with(|pool| {
            let child = pool.entry("local").unwrap();
            assert_eq!(child.opened_by.as_deref(), Some("held"));
            assert_eq!(child.opened_by_session.as_deref(), Some("confirmed"));
            assert_eq!(
                pool.entry("remote").unwrap().opened_by_session.as_deref(),
                Some("old")
            );
            assert_eq!(pool.owner_entry(None, pending).unwrap().tab_id, "held");
            assert_eq!(pool.entries.len(), 3);
        });
    }

    /// A bot's agy Home whose pictures filled its conversation goes on in a new one (`movedFrom`). The worker it opened
    /// before a relaunch names its opener by the old conversation alone (no tab id survives a relaunch): it follows to
    /// the new one, so its report, its done mail and `mine` still find the Home, here and after the next relaunch
    /// (the saved layout). A new conversation (no `movedFrom`) moves nobody; another tab's or device's child stays.
    #[tokio::test]
    async fn a_conversation_continued_in_a_new_one_keeps_the_sessions_it_opened() {
        use crate::agent::ProviderCliKind;
        let owner = crate::hub::Local {
            ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
            push: |_, _| {},
        };
        crate::hub::open_local(&super::super::KIND, 594, &json!({}), owner).unwrap();
        let ctx = super::super::ctx_of(594).unwrap();
        let agy = BackendId::ProviderCli(ProviderCliKind::Antigravity);
        let handle = |id: &str| json!(ResumeHandle::new(agy, id));
        ctx.with(|pool| {
            let mut home = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
            home.cwd = Some("/work".into());
            pool.entries.push(home);
            let home = pool.entry_mut("held").unwrap();
            home.backend = Some(agy);
            home.page.lane = Some("home-lane".into());
            home.resume_handle = Some(ResumeHandle::new(agy, "conv-full"));
            for (seq, id, win) in [(2, "worker", 7), (3, "remote", 7), (4, "other", 8)] {
                let mut child = Entry::new(seq, id.into(), win, "agent".into(), "ready".into());
                child.agent_opened = true;
                child.opened_by_session = Some("conv-full".into());
                pool.entries.push(child);
            }
            pool.entry_mut("remote").unwrap().opened_by_device = Some("desk".into());
            pool.entry_mut("other").unwrap().opened_by = Some("another-tab".into());
        });
        ctx.register_session_file("held", "conv-full")
            .await
            .unwrap();
        let event = |data| LaneEvent {
            name: "sidecar.resumeHandle".into(),
            data,
            bin: None,
        };
        let opener_of = |id: &str| {
            ctx.with(|pool| {
                let pool: &Pool = pool;
                let child = pool.entry(id).unwrap();
                super::super::desktop_control::opener(pool, child).map(str::to_owned)
            })
        };
        assert_eq!(opener_of("worker").as_deref(), Some("held"));

        let mut moved = json!({"resumeHandle": handle("conv-fresh"), "movedFrom": "conv-full"});
        moved["resumeHandle"]["continuedFromId"] = json!("conv-full");
        feed_desktop(&ctx, "held", "home-lane", &event(moved))
            .await
            .unwrap();
        let status = || ctx.with(|pool| pool.tab_status(pool.entry("held").unwrap(), "/work"));
        let continued = status();
        assert_eq!(continued["continuedFromId"], "conv-full");
        assert!(!continued.contains_key("previousPendingId"));
        assert!(continued["resumeHandle"].get("continuedFromId").is_none());
        // A later handle update and a tab list read still describe the same live transition.
        ctx.feed("held", "resumeHandle", &handle("conv-fresh"), false)
            .await
            .unwrap();
        assert_eq!(status()["continuedFromId"], "conv-full");
        ctx.with(|pool| {
            assert_eq!(pool.owner_entry(None, "conv-fresh").unwrap().tab_id, "held");
            let worker = pool.entry("worker").unwrap();
            assert_eq!(worker.opened_by_session.as_deref(), Some("conv-fresh"));
            assert!(
                worker.opened_by.is_none(),
                "still a child a relaunch restored"
            );
            for id in ["remote", "other"] {
                assert_eq!(
                    pool.entry(id).unwrap().opened_by_session.as_deref(),
                    Some("conv-full"),
                    "{id}"
                );
            }
        });
        assert_eq!(opener_of("worker").as_deref(), Some("held"));
        let saved = ctx.with(|pool| {
            let mut descriptor = serde_json::Map::new();
            pool.entry("worker")
                .unwrap()
                .save_bindings(&mut descriptor, 4);
            descriptor
        });
        assert_eq!(
            saved["openedBy"], "conv-fresh",
            "the next relaunch finds it"
        );

        // ⌘N: another conversation, not this one moved. Its children keep the old opener.
        let fresh = json!({"resumeHandle": handle("conv-other")});
        feed_desktop(&ctx, "held", "home-lane", &event(fresh))
            .await
            .unwrap();
        assert!(!status().contains_key("continuedFromId"));
        ctx.with(|pool| {
            assert_eq!(
                pool.entry("worker").unwrap().opened_by_session.as_deref(),
                Some("conv-fresh")
            );
        });
        // A paired host's stale hint or a move between accounts cannot join two transcripts.
        let mut stale = handle("next");
        stale["continuedFromId"] = json!("conv-full");
        ctx.feed("held", "resumeHandle", &stale, true)
            .await
            .unwrap();
        assert!(!status().contains_key("continuedFromId"));
        let mut switched = handle("another-account");
        switched["continuedFromId"] = json!("next");
        switched["metadata"] = json!({"accountId":"other"});
        ctx.feed("held", "resumeHandle", &switched, true)
            .await
            .unwrap();
        assert!(!status().contains_key("continuedFromId"));
    }

    #[test]
    fn an_unwritten_worker_moves_only_after_stock_publishes_the_new_path() {
        let mut entry = Entry::new(9, "worker".into(), 6, "agent".into(), "asleep".into());
        entry.cwd = Some("/work".into());
        entry.page.lane = Some("stock".into());
        entry.previous_session = Some("old.jsonl".into());
        entry.session_file = entry.previous_session.clone();
        entry.former = Some(("old.jsonl".into(), vec!["first".into()]));
        assert!(switched_identity(&entry, "stock").is_none());
        entry.session_file = Some("new.jsonl".into());
        let (_, previous, current, _) = switched_identity(&entry, "stock").unwrap();
        assert_eq!(
            (previous.as_str(), current.as_str()),
            ("old.jsonl", "new.jsonl")
        );
        assert_eq!(entry.former.unwrap().0, previous);
    }

    pub(in crate::pool) fn bot_control(
        events: &crate::server::Events,
        port: u64,
        dir: &std::path::Path,
        home: &str,
    ) -> crate::agentctl::service::AgentControl {
        use crate::agentctl::{
            journal::{bots::BotRecord, system_clock},
            service::{AgentControl, Files},
        };
        let control = AgentControl::new(
            crate::ports::Port::open(events, port, Default::default()).unwrap(),
            Default::default(),
            &Files {
                bots: Some(dir.join("bots.json")),
                momo_home: Some(dir.into()),
                ..Default::default()
            },
            Default::default(),
            system_clock(),
        )
        .unwrap();
        control.bots().add(BotRecord {
            id: "ada".into(),
            name: "Ada".into(),
            folder: dir.display().to_string(),
            home: Some(home.into()),
            sessions: vec![home.into()],
            ..Default::default()
        });
        control
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Sender {
        Agent,
        Schedule,
        Person,
        Paired,
    }

    async fn switched_turn(sender: Sender, reopened: bool, worker: bool) {
        use crate::agentctl::service::{self, desktop::PORT, wrap::wrap_agent_message};
        use crate::pool::{DESKTOP, desktop_control, on_pool, peer, turn};
        const TAB: &str = "paired-holder";
        // The desktop hub holds instance zero for the process lifetime.
        let dir = tempfile::tempdir().unwrap();
        const CHILD: &str = "MOMO_TEST_SWITCHED_TURN";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", std::thread::current().name().unwrap()])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", dir.path())
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&result.stdout);
            assert!(
                result.status.success() && out.contains("1 passed"),
                "{out}\n{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return;
        }
        crate::server::registry();
        let (events, _tx, _rx) = crate::server::Events::capture();
        if sender == Sender::Paired {
            std::fs::write(dir.path().join("remote-peers.json"), json!({"v":1,"peers":[{
                "deviceId":"paired","name":"Laptop","staticPub":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
                "nodeId":"node","login":null,"pairedAt":1
            }]}).to_string()).unwrap();
        }
        let mut seen = peer::test_owner(events.clone(), dir.path().into()).await;
        let a = "/test/held.jsonl";
        let replacement = dir.path().join("replacement.jsonl");
        let b = replacement.to_str().unwrap();
        let ctl = bot_control(&events, PORT, dir.path(), a);
        ctl.switched_home(dir.path().to_str().unwrap(), a, b, None)
            .unwrap();
        service::test_register(PORT, ctl.clone());
        let profile = dir.path().to_owned();
        let (answer, origin) = on_pool(Some(DESKTOP), move |ctx| {
            Box::pin(async move {
                let ctx = ctx.unwrap();
                ctx.with(|pool| {
                    let e = pool.entry_mut(TAB).unwrap();
                    e.opened_by = reopened.then(|| "parent".into());
                    e.agent_opened = worker;
                });
                let text = if sender == Sender::Agent {
                    wrap_agent_message("task", "parent", Some("chat"))
                } else {
                    "hello".to_owned()
                };
                let command = json!({"type":"prompt","message":text});
                let answer = match sender {
                    Sender::Agent => {
                        desktop_control::command(&ctx, TAB, command, sidecar::COMMAND_TIMEOUT).await
                    }
                    Sender::Paired => {
                        let host = crate::ipc::IpcContext {
                            caller: serde_json::from_value(
                                json!({"key":"peer","deviceId":"paired"}),
                            )
                            .unwrap(),
                            user_data: Some(profile),
                        };
                        crate::ipc::rpc::from_peer(
                            host,
                            7,
                            json!({"tabId":TAB,"command":command}),
                            "test-turn".into(),
                        )
                        .await
                    }
                    Sender::Person | Sender::Schedule => {
                        let ticket = turn::reserve_turn(Some(DESKTOP), 7, Some(TAB.into()))
                            .await
                            .unwrap()
                            .unwrap();
                        let ticket = if sender == Sender::Person {
                            ticket.with_page_input()
                        } else {
                            ticket
                        };
                        ticket
                            .send(command, sidecar::COMMAND_TIMEOUT, Some(profile), None)
                            .await
                    }
                };
                for frame in [
                    json!({"type":"agent_start"}),
                    json!({"type":"message_end","message":{"role":"user","content":text}}),
                ] {
                    let projected = ctx.page_batch(TAB, vec![frame], None);
                    ctx.feed_events(TAB, &Value::Array(projected))
                        .await
                        .unwrap();
                }
                (
                    answer,
                    ctx.with(|p| p.entry(TAB).unwrap().run_origin.clone()),
                )
            })
        })
        .await
        .unwrap();
        let bot = ctl.bot_named("ada").unwrap();
        service::test_unregister(PORT);
        ctl.host.port().close();
        peer::test_close().await;
        let reply = answer.unwrap();
        assert_eq!(reply["success"], true, "{reply}");
        assert_eq!(seen.try_recv().unwrap()["type"], "prompt");
        assert_eq!(
            origin.as_ref().map(|o| o.session.as_str()),
            (sender == Sender::Agent).then_some("chat")
        );
        if matches!(sender, Sender::Person | Sender::Paired) && !worker {
            assert!(bot.superseded_sessions.is_empty());
            assert_eq!(bot.sessions, [b, a]);
        } else {
            assert_eq!(bot.sessions, [b]);
            assert_eq!(bot.superseded_sessions[a], b);
        }
    }

    #[tokio::test]
    async fn switched_bot_external_agent_turn_keeps_alias_without_an_opener() {
        switched_turn(Sender::Agent, false, false).await;
    }

    #[tokio::test]
    async fn switched_bot_user_turn_in_agent_reopened_tab_detaches() {
        switched_turn(Sender::Person, true, false).await;
    }

    #[tokio::test]
    async fn switched_bot_paired_user_turn_in_agent_reopened_tab_detaches() {
        switched_turn(Sender::Paired, true, false).await;
    }

    #[tokio::test]
    async fn switched_bot_schedule_keeps_alias() {
        switched_turn(Sender::Schedule, false, false).await;
    }

    #[tokio::test]
    async fn switched_bot_true_worker_keeps_alias() {
        switched_turn(Sender::Person, true, true).await;
    }

    #[tokio::test]
    async fn switched_bot_original_turn_detaches_even_before_the_next_host_snapshot() {
        switched_turn(Sender::Person, false, false).await;
    }

    #[tokio::test]
    async fn switched_bot_deleted_after_close_stays_deleted() {
        failed_switch(92881, "delete").await;
    }

    #[tokio::test]
    async fn switched_bot_next_move_after_close_wins() {
        failed_switch(92882, "move").await;
    }

    #[tokio::test]
    async fn switched_bot_consecutive_failed_moves_keep_the_confirmed_id() {
        failed_switch(92883, "confirm").await;
    }

    #[tokio::test]
    async fn switched_bot_recovers_after_close_without_another_change() {
        failed_switch(92884, "recover").await;
    }

    async fn failed_switch(port: u64, action: &str) {
        use crate::agent::ProviderCliKind;
        use crate::agentctl::journal::bots::Bots;
        let (dir, ctx) = super::super::desktop_resume::test_desktop();
        let file = dir.path().join("bots.json");
        let cwd = dir.path().to_str().unwrap();
        let (events, _tx, mut frames) = crate::server::Events::capture();
        let [a, b, c] = ["a", "b", "c"].map(|name| {
            dir.path()
                .join(format!("{name}.jsonl"))
                .display()
                .to_string()
        });
        let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
        let native = action == "confirm";
        let b = if native {
            "momo-pending-0123456789abcdef0123456789abcdef".to_owned()
        } else {
            b
        };
        let c = if native { "confirmed".to_owned() } else { c };
        let control = bot_control(&events, port, dir.path(), &a);
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            entry.cwd = Some(cwd.into());
            entry.backend = native.then_some(backend);
            entry.page.lane = Some("installed".into());
            entry.previous_session = Some(a.clone());
            entry.session_file = Some(b.clone());
            entry.former = Some((a.clone(), vec!["first".into()]));
            entry.resume_handle = native.then(|| ResumeHandle::new(backend, &b));
        });
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(!record_switch(&ctx, "held", "discarded", || Some(
            control.clone()
        )));
        assert!(!record_switch(&ctx, "held", "installed", || None));
        assert!(record_switch(&ctx, "held", "installed", || Some(
            control.clone()
        )));
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            assert!(entry.previous_session.is_none());
            assert_eq!(entry.former.as_ref().unwrap().0, b);
            if action == "recover" {
                entry.session_file = Some("independent".into());
            }
        });
        assert!(!record_switch(&ctx, "held", "installed", || Some(
            control.clone()
        )));
        control.bots().observe(cwd, &b);
        if native {
            assert!(
                control
                    .switched_home(cwd, &b, &c, Some(ResumeHandle::new(backend, &c)))
                    .is_some()
            );
            control.bots().observe(cwd, &c);
        }
        let _ = ctx.release("held").await;
        assert!(ctx.with(|pool| pool.entry("held").is_none()));
        std::fs::remove_dir(&file).unwrap();
        match action {
            "delete" => {
                assert!(control.bots().forget_sessions(|path, _| path == b));
            }
            "move" => {
                assert!(control.switched_home(cwd, &b, &c, None).is_some());
            }
            _ => {}
        }
        control.observe_bots();
        let saved = Bots::new(Some(file));
        let bot = saved.find("ada").unwrap();
        if action == "delete" {
            assert!(!bot.has_session(&b), "{:?}", bot.sessions);
            assert!(bot.superseded_sessions.is_empty());
        } else {
            let target = if action == "recover" { &b } else { &c };
            assert_eq!(bot.sessions, [target.as_str()]);
            assert_eq!(bot.home.as_ref(), Some(target));
            assert_eq!(bot.superseded_sessions[&a], *target);
            if target == &c {
                assert_eq!(bot.superseded_sessions[&b], c);
            }
        }
        assert!(std::iter::from_fn(|| frames.try_recv().ok()).any(|frame| {
            let value: Value = serde_json::from_slice(frame.parts().0).unwrap();
            value["event"] == "sessions.changed" && value["data"]["index"] == "desktop"
        }));
        control.host.port().close();
    }

    #[tokio::test]
    async fn switched_bot_tracks_a_new_file_after_same_account_recovery_on_the_host() {
        let (dir, ctx) = super::super::desktop_resume::test_desktop();
        let host = super::super::peer::HOST;
        let old = dir
            .path()
            .join("unwritten.jsonl")
            .to_string_lossy()
            .into_owned();
        let new = dir
            .path()
            .join("replacement.jsonl")
            .to_string_lossy()
            .into_owned();
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            entry.win_id = host;
            entry.account_id = Some("same".into());
            entry.backend = Some(BackendId::Omp);
            entry.status = "exited".into();
            entry.session_file = Some(old.clone());
        });
        let target = Choice::new(BackendId::Omp, "same".into(), Some("next".into()), None);
        let change = Change::reserve(&ctx, host, "held", target, None).unwrap();
        ctx.with(|pool| {
            let entry = pool.entry_mut("held").unwrap();
            change.install_candidate(entry, true, &json!({"status":"ready"}));
            confirm_stock_resume(entry, &old);
            assert!(
                entry.previous_session.is_none(),
                "a successful resume must not swallow New chat"
            );
            change.install_candidate(entry, true, &json!({"status":"ready"}));
            entry.page.lane = Some("replacement".into());
            assert!(switched_identity(entry, "replacement").is_none());
            // session_open starts a new session for an unwritten file. Only
            // get_state identifies the actual file after ready.
            confirm_stock_resume(entry, &new);
            entry.session_file = Some(new.clone());
            let (_, from, to, _) = switched_identity(entry, "replacement").unwrap();
            assert_eq!((from, to), (old, new));
        });
    }

    #[test]
    fn switched_home_waits_for_its_own_lane_and_account() {
        let mut entry = Entry::new(9, "hosted-21".into(), 6, "agent".into(), "ready".into());
        let backend = BackendId::DirectApi(DirectApiProvider::Anthropic);
        entry.backend = Some(backend);
        entry.cwd = Some("/work".into());
        entry.page.lane = Some("current".into());
        entry.previous_session = Some("first".into());
        entry.account_id = Some("new".into());
        entry.session_file = Some("second".into());
        assert!(switched_identity(&entry, "current").is_none());
        let mut handle = ResumeHandle::new(backend, "second");
        handle.set_account_id("old");
        entry.resume_handle = Some(handle.clone());
        assert!(switched_identity(&entry, "current").is_none());
        handle.set_account_id("new");
        entry.resume_handle = Some(handle);
        assert!(switched_identity(&entry, "retired").is_none());
        let (_, previous, current, handle) = switched_identity(&entry, "current").unwrap();
        assert_eq!((previous.as_str(), current.as_str()), ("first", "second"));
        assert_eq!(handle.unwrap().account_id(), Some("new"));
        assert_eq!(entry.previous_session.as_deref(), Some("first"));
    }

    #[tokio::test]
    async fn only_the_installed_desktop_lane_settles_and_changes_the_session_owner() {
        let owner = crate::hub::Local {
            ask: |_, _, _| Box::pin(async { Ok(Value::Null) }),
            push: |_, _| {},
        };
        crate::hub::open_local(&super::super::KIND, 43, &json!({}), owner).unwrap();
        let ctx = super::super::ctx_of(43).unwrap();
        let mut entry = Entry::new(9, "held".into(), 6, "agent".into(), "starting".into());
        entry.cwd = Some("/work".into());
        entry.page.lane = Some("current".into());
        let _start = entry.command_start().unwrap();
        ctx.with(|pool| pool.entries.push(entry));
        let event = |name: &str, data| LaneEvent {
            name: name.to_owned(),
            data,
            bin: None,
        };
        let ready = event(
            "sidecar.status",
            json!({"payload":{"status":"ready","cwd":"/work"}}),
        );
        feed_desktop(&ctx, "held", "old", &ready).await.unwrap();
        assert!(ctx.with(|pool| pool.entries[0].starting.is_some()));
        feed_desktop(&ctx, "held", "current", &ready).await.unwrap();
        assert!(ctx.with(|pool| pool.entries[0].starting.is_none()));
        let facts = super::super::desktop_ask(43, "facts", json!({"tabs":["held"]}))
            .await
            .unwrap();
        assert_eq!(facts["held"]["cwd"], "/work");
        ctx.with(|pool| pool.entries[0].resuming = true);
        let restart = super::super::desktop_ask(43, "restartFacts", json!({"tab":"held"}))
            .await
            .unwrap();
        assert_eq!(restart, json!({"status":"ready","resuming":true}));
        ctx.with(|pool| pool.entries[0].resuming = false);
        let file = event("sidecar.tabSession", json!({"sessionPath":"/work/s.jsonl"}));
        feed_desktop(&ctx, "held", "current", &file).await.unwrap();
        assert!(ctx.with(|pool| pool.owner_entry(None, "/work/s.jsonl").is_some()));
        ctx.with(|pool| {
            let entry = &mut pool.entries[0];
            entry.page.lane = Some("other".into());
            entry.backend = Some(BackendId::DirectApi(DirectApiProvider::Anthropic));
        });
        let id = "direct:12345678-1234-1234-1234-123456789012";
        let handle = ResumeHandle::new(BackendId::DirectApi(DirectApiProvider::Anthropic), id);
        let resume = event("sidecar.resumeHandle", json!({"resumeHandle":handle}));
        feed_desktop(&ctx, "held", "other", &resume).await.unwrap();
        feed_desktop(&ctx, "held", "current", &file).await.unwrap();
        ctx.with(|pool| {
            assert!(pool.owner_entry(None, "/work/s.jsonl").is_none());
            assert_eq!(
                pool.owner_entry(None, id).unwrap().resume_handle,
                Some(handle)
            );
        });
    }

    #[test]
    fn a_provider_qualifier_never_truncates_an_upstream_or_router_id() {
        for (id, sub, expected, expected_sub, selector) in [
            (
                "anthropic/sonnet",
                None,
                "sonnet",
                "anthropic",
                "anthropic/sonnet",
            ),
            (
                "anthropic/sonnet",
                Some("openrouter"),
                "anthropic/sonnet",
                "openrouter",
                "openrouter/anthropic/sonnet",
            ),
            (
                "vendor/default",
                None,
                "vendor/default",
                "vendor",
                "vendor/default",
            ),
            (
                "openrouter/auto",
                None,
                "openrouter/auto",
                "openrouter",
                "openrouter/auto",
            ),
        ] {
            let target = Choice::new(
                BackendId::Omp,
                "a".into(),
                Some(id.into()),
                sub.map(str::to_owned),
            );
            assert_eq!(target.model.as_deref(), Some(expected));
            assert_eq!(target.provider.as_deref(), Some(expected_sub));
            assert_eq!(target.model_spec().as_deref(), Some(selector));
        }
        let direct = Choice::new(
            BackendId::DirectApi(DirectApiProvider::OpenRouter),
            "a".into(),
            Some("anthropic/sonnet".into()),
            Some("open_router".into()),
        );
        assert_eq!(direct.provider, None);
        assert_eq!(direct.model_spec().as_deref(), Some("anthropic/sonnet"));
    }

    #[test]
    fn the_switch_keeps_the_last_forty_text_turns_and_worker_mail() {
        let mut rows: Vec<_> = (0..42)
            .map(|i| json!({"role":"assistant","content":i.to_string()}))
            .collect();
        rows.extend([
            json!({"role":"tool","content":"private"}),
            json!({"role":"custom","customType":"other","content":"not a turn"}),
            json!({"role":"custom","customType":"momo.mail","content":" question "}),
            json!({"role":"assistant","content":[{"text":"one"},{"image":"blob"},{"text":"two"}]}),
        ]);
        let kept = history(&rows, None);
        assert_eq!(kept.len(), 40);
        assert_eq!(kept[0].content, "4");
        assert_eq!(kept[38].role, "user");
        assert_eq!(kept[38].content, "question");
        assert_eq!(kept[38].attribution.as_deref(), Some("agent"));
        for (row, expected) in [
            (
                json!({"role":"user","content":"question","attribution":"agent"}),
                Some("agent"),
            ),
            (json!({"role":"user","content":"question"}), None),
            (
                json!({"role":"custom","customType":"momo.mail","content":"question","attribution":"user"}),
                None,
            ),
        ] {
            assert_eq!(
                history_message(&row).unwrap().attribution.as_deref(),
                expected
            );
        }
        assert_eq!(kept[39].content, "one\ntwo");
    }

    #[tokio::test]
    async fn account_rotation_keeps_the_live_selector_even_before_a_resume_handle_exists() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let backend = BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
        let name = "rotating-effort";
        ctx.with(|pool| {
            let e = pool.entry_mut("held").unwrap();
            e.backend = Some(backend);
            e.account_id = Some("first".into());
            e.model_id = Some("gpt".into());
        });
        for configured in ["xhigh", "auto"] {
            let _seen = sidecar::register_test_command_lane_with_state(
                name,
                Some(json!({
                    "thinkingConfigured":configured,"thinkingLevel":"xhigh"
                })),
            );
            ctx.name_lane("held", Some(name.into()));
            let target = Choice::new(backend, "second".into(), Some("gpt".into()), None);
            let change = Change::reserve(&ctx, 6, "held", target, None).unwrap();
            let account = change.candidate_account(false).await.unwrap();
            sidecar::unregister_test_lane(name);
            let launch =
                select_launch(&registry, &json!({"fresh":true,"restoredAccount":account})).unwrap();
            assert_eq!(launch["accountId"], "second");
            assert_eq!(launch["effort"], configured);
        }
    }

    #[tokio::test]
    async fn a_ready_replacement_owns_the_catalog_until_sleep_or_detach() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let name = "model-catalog-replacement";
        let mut requests =
            crate::sidecar::register_test_command_lane_with_state(name, Some(json!({"models":[]})));
        let owners =
            || std::sync::Arc::strong_count(&registry.hold_omp_catalog(Some("work".into()))) - 1;
        // A newly installed lane and a wake-up on the same lane both reach
        // ready before the switch reservation has been released.
        for waking in [false, true] {
            let change = Change::reserve(
                &ctx,
                6,
                "held",
                Choice::new(BackendId::Omp, "work".into(), None, None),
                None,
            )
            .unwrap();
            if !waking {
                ctx.name_lane("held", Some(name.into()));
            }
            ctx.with(|pool| {
                pool.accounts_override = Some(registry.clone());
                let entry = pool.entry_mut("held").unwrap();
                entry.backend = Some(crate::agent::BackendId::Omp);
                entry.account_id = Some("work".into());
            });
            assert_eq!(owners(), 0);
            ctx.page_status("held", &json!({"status":"ready"}));
            assert_eq!(owners(), 1);
            drop(change);
            crate::hub::run_here();
            let command = tokio::time::timeout(std::time::Duration::from_secs(5), requests.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(command["type"], "get_available_models");
            crate::hub::run_here();
            if waking {
                ctx.name_lane("held", None);
            } else {
                ctx.page_status("held", &json!({"status":"asleep"}));
            }
            assert_eq!(owners(), 0);
        }
        crate::sidecar::unregister_test_lane(name);
    }

    #[tokio::test]
    async fn desktop_commands_cancel_quota_before_selecting_the_lane() {
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        let lane = "quota-session-commands";
        let mut commands = sidecar::register_test_command_lane_with_state(
            lane,
            Some(json!({"backend":{"kind":"directApi"}})),
        );
        ctx.name_lane("held", Some(lane.into()));
        for (i, kind) in ["new_session", "set_model"].iter().enumerate() {
            let retry = ctx.with(|p| p.entries[0].begin_quota_retry());
            let result = super::super::desktop_gui::page(
                &ctx,
                "held",
                &json!({"win":6,"command":{"type":kind,"modelId":"other"}}),
            )
            .await
            .unwrap();
            assert_eq!(result["success"], true, "{result}");
            assert_eq!(commands.try_recv().unwrap()["type"], *kind);
            ctx.with(|p| {
                let e = &p.entries[0];
                assert_eq!(e.touched, i as u64 + 1);
                assert!(!e.busy() && !e.reject_close_busy());
                assert!(check(p, 6, "held", Some(retry)).is_err());
            });
        }
        // A manual account picker accepts the same tab but a foreign window
        // must not be able to cancel its pending continuation.
        ctx.with(|p| p.entries[0].begin_quota_retry());
        assert!(queue(&ctx, 7, "held", None).await.is_err());
        assert!(ctx.with(|p| p.entries[0].busy()));
        drop(queue(&ctx, 6, "held", None).await.unwrap());
        assert!(!ctx.with(|p| p.entries[0].reject_close_busy()));
        sidecar::unregister_test_lane(lane);
    }

    #[tokio::test]
    async fn ipc_abort_wakes_quota_candidate_and_revokes_a_queued_prompt() {
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        let lane = "quota-abort";
        let mut commands = sidecar::register_test_command_lane_with_state(
            lane,
            Some(json!({"backend":{"kind":"directApi"}})),
        );
        ctx.name_lane("held", Some(lane.into()));
        let token = ctx.with(|p| p.entries[0].begin_quota_retry());
        let change = Change::reserve(
            &ctx,
            6,
            "held",
            Choice::new(BackendId::Omp, "next".into(), None, None),
            Some(token),
        )
        .unwrap();
        let stop = || {
            super::super::ipc_abort_in(
                &ctx,
                6,
                Some("held".into()),
                json!({}),
                LocalCommand::page_abort(&json!({"type":"abort"})).unwrap(),
                sidecar::COMMAND_TIMEOUT,
            )
        };
        let wait = change.preparing(std::future::pending::<R<()>>());
        tokio::time::timeout(Duration::from_secs(1), async {
            let (cancelled, answer) = tokio::join!(biased; wait, stop());
            assert!(cancelled.is_err());
            assert_eq!(answer.unwrap().unwrap()["success"], true);
        })
        .await
        .unwrap();
        drop(change);
        assert_eq!(commands.try_recv().unwrap()["type"], "abort");
        assert!(ctx.with(|p| !p.entries[0].reject_close_busy() && p.entries[0].tracking.stopped));

        let (token, target, live) = ctx.with(|p| {
            let e = &mut p.entries[0];
            e.tracking.stopped = false;
            let token = e.begin_quota_retry();
            assert!(
                e.tracking
                    .run
                    .dispatch_pending_start(token, Some("late".into()))
            );
            (
                token,
                e.local_lane.clone().unwrap(),
                e.quota_retry.as_ref().unwrap().live.subscribe(),
            )
        });
        let target = target.turn_target().await.unwrap().while_live(live);
        // Poll submit once to put it in the lane inbox, then Stop on this same
        // executor tick before the receiver can admit it.
        let late = target.submit(
            token,
            json!({"type":"prompt","id":"late"}),
            sidecar::COMMAND_TIMEOUT,
        );
        let (late, stop) = tokio::join!(biased; late, stop());
        assert!(late.is_err());
        assert_eq!(stop.unwrap().unwrap()["success"], true);
        assert_eq!(commands.try_recv().unwrap()["type"], "abort");
        assert!(commands.try_recv().is_err());
        ctx.feed_events("held", &json!([{"type":"agent_start"}]))
            .await
            .unwrap();
        assert!(ctx.with(|p| p.entries[0].tracking.stopped));
        sidecar::unregister_test_lane(lane);
    }

    #[test]
    fn the_pool_refuses_a_pending_turn_or_foreign_window_before_the_snapshot() {
        let mut pool = Pool::default();
        let mut entry = Entry::new(42, "held".into(), 5, "agent".into(), "ready".into());
        entry.viewers.push(-2);
        pool.entries.push(entry);
        assert_eq!(
            check(&pool, 8, "held", None).err().unwrap().code,
            "tab_not_found"
        );
        assert!(check(&pool, -2, "held", None).is_ok());
        pool.entries[0].switching_backend = true;
        assert_eq!(check(&pool, 5, "held", None).err().unwrap().code, "busy");
        pool.entries[0].switching_backend = false;
        let token = pool.entries[0].tracking.run.begin_pending_start();
        assert_eq!(check(&pool, 5, "held", None).err().unwrap().code, "busy");
        assert!(check(&pool, 5, "held", Some(token)).is_ok());
        let sibling = pool.entries[0].tracking.run.begin_pending_start();
        assert!(check(&pool, 5, "held", Some(token)).is_err());
        pool.entries[0].tracking.run.cancel_pending_start(sibling);
        pool.entries[0]
            .tracking
            .run
            .dispatch_pending_start(token, Some("prompt".into()));
        assert!(check(&pool, 5, "held", Some(token)).is_err());
        assert_eq!(check(&pool, 5, "held", None).err().unwrap().code, "busy");
        assert!(pool.entries[0].tracking.run.cancel_pending_start(token));
        assert!(check(&pool, 5, "held", None).is_ok());
    }

    fn test_account(registry: &AccountRegistry) -> crate::accounts::RegisteredAccount {
        registry
            .add_api(crate::accounts::AddApiRequest {
                backend: BackendId::DirectApi(DirectApiProvider::Anthropic),
                label: "Test".into(),
                api_key: "sk-ant-test-selection-123456".into(),
                custom_base_url: None,
            })
            .account
            .unwrap()
    }

    #[tokio::test]
    async fn startup_sign_in_rejects_missing_and_non_omp_accounts() {
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let other = test_account(&registry);
        for id in ["missing", &other.id] {
            let mut acquire = super::super::windows::Acquire::default();
            assert_eq!(
                bind_omp_sign_in(&registry, &mut acquire, id)
                    .unwrap_err()
                    .code,
                "needs_account"
            );
            assert!(acquire.account_id.is_none());
            assert!(!acquire.omp_sign_in);
        }
    }

    const POLICY_ERROR: &str =
        "Could not read the isolated OMP account's disabledProviders setting.";

    #[tokio::test(start_paused = true)]
    async fn startup_source_waits_for_ready_and_preserves_the_policy_failure() {
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        let lane = "startup-source";
        let _commands = sidecar::register_test_command_lane_with_state(lane, None);
        ctx.name_lane("held", Some(lane.into()));
        let choice = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(&ctx, 6, "held", choice, None).unwrap();
        for (seconds, status) in [(16, "ready"), (15, "error")] {
            ctx.with(|p| p.entries[0].status = "starting".into());
            let finish = async {
                tokio::time::sleep(Duration::from_secs(seconds)).await;
                ctx.with(|p| {
                    let e = &mut p.entries[0];
                    e.status = status.into();
                    e.failure = Some(json!({"message":POLICY_ERROR}));
                    e.sync_local_status(&Value::Null);
                });
            };
            let (result, ()) = tokio::join!(biased; change.settle(), finish);
            if status == "ready" {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().message, POLICY_ERROR);
            }
        }
        ctx.with(|p| p.entries[0].status = "starting".into());
        let before = tokio::time::Instant::now();
        assert_eq!(change.settle().await.unwrap_err().code, "sidecar_not_ready");
        assert!(before.elapsed() >= super::super::lane::START_WAIT);
        assert!(before.elapsed() < Duration::from_secs(61));
        sidecar::unregister_test_lane(lane);
    }

    #[tokio::test(start_paused = true)]
    async fn startup_candidate_waits_for_ready_and_rejects_stale_results() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let mut account = test_account(&registry);
        for case in ["ready", "error", "timeout", "removed", "closed"] {
            if case == "closed" {
                account = test_account(&registry);
            }
            let choice = Choice::new(account.backend, account.id.clone(), None, None);
            let change = Change::reserve(&ctx, 6, "held", choice, None).unwrap();
            let id = format!("startup-candidate-{case}");
            let _commands = sidecar::register_test_command_lane_with_state(&id, None);
            let candidate = Candidate {
                lane: sidecar::local_lane(&id).unwrap(),
                id: id.clone(),
                status: Value::Null,
                pending: vec![],
                installed: false,
            };
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let finish = async {
                if case == "closed" {
                    ctx.with(|p| p.entries.clear());
                } else if case == "removed" {
                    assert!(registry.remove(&account.id).ok);
                }
                let delay = match case {
                    "error" => 15,
                    "timeout" => 61,
                    _ => 16,
                };
                tokio::time::sleep(Duration::from_secs(delay)).await;
                let payload = if case == "error" {
                    json!({"status":"error","message":POLICY_ERROR})
                } else {
                    json!({"status":"ready"})
                };
                let sent = tx.send(LaneEvent {
                    name: "sidecar.status".into(),
                    data: json!({"payload":payload}),
                    bin: None,
                });
                if case == "timeout" {
                    assert!(sent.is_err());
                }
            };
            let (result, ()) =
                tokio::join!(biased; change.wait_candidate(&registry, candidate, rx), finish);
            match case {
                "ready" => assert_eq!(result.unwrap().status["status"], "ready"),
                "error" => assert_eq!(result.err().unwrap().message, POLICY_ERROR),
                "closed" => assert_eq!(result.err().unwrap().code, "tab_not_found"),
                "removed" => assert_eq!(result.err().unwrap().code, "account_disabled"),
                _ => assert!(result.err().unwrap().message.contains("Timed out")),
            }
            sidecar::unregister_test_lane(&id);
        }
    }

    #[tokio::test]
    async fn a_failed_initial_launch_rolls_back_while_reserved_then_a_ready_one_commits() {
        let owner = crate::hub::Local {
            ask: |id, q, item| {
                assert_eq!(q, "switchBackend");
                let ctx = super::super::ctx_of(id).unwrap();
                Box::pin(async move {
                    ctx.with(|pool| {
                        let e = pool.entry_mut("held").unwrap();
                        assert!(e.switching_backend);
                        if item["rollback"] == true {
                            assert_eq!(item["switchGen"], e.switch_gen);
                            assert_eq!(item["expectedLane"], "candidate");
                            assert_eq!(item["initialHistory"][0]["content"], "unsent");
                            e.page.lane = None;
                            e.status = "waiting".into();
                            return Ok(json!(true));
                        }
                        assert!(item["expectedLane"].is_null());
                        assert!(e.account_id.is_none());
                        e.page.lane = Some("candidate".into());
                        e.status = if item["modelId"] == "failed" { "error" } else { "ready" }.into();
                        Ok(json!({"switched":true, "lane":"candidate","history":[{"role":"user","content":"unsent"}]}))
                    })
                })
            },
            push: |_, _| {},
        };
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let account = test_account(&registry);
        crate::hub::open_local(&super::super::KIND, 42, &json!({}), owner).unwrap();
        let ctx = super::super::ctx_of(42).unwrap();
        let mut entry = Entry::new(1, "held".into(), 5, "agent".into(), "waiting".into());
        entry.cwd = Some("/work".into());
        ctx.with(|pool| pool.entries.push(entry));
        for (model, ok) in [("failed", false), ("next", true)] {
            let choice = Choice::new(
                account.backend,
                account.id.clone(),
                Some(model.into()),
                None,
            );
            let change = Change::reserve(&ctx, 5, "held", choice, None).unwrap();
            assert_eq!(change.apply(&registry).await.is_ok(), ok);
            drop(change);
            ctx.with(|pool| {
                let entry = pool.entry("held").unwrap();
                assert_eq!(entry.model_id.as_deref(), ok.then_some(model));
                assert_eq!(entry.account_id.as_ref(), ok.then_some(&account.id));
                assert_eq!(entry.status, if ok { "ready" } else { "waiting" });
                assert!(!entry.switching_backend);
                assert!(entry.switch_target.is_none());
            });
        }
    }

    /// #781 review (3rd): a chat whose lane is not running (its account went) switches from its saved session. The
    /// reports that session journaled are read from the whole file, not from the tail the handoff reads, whose rows
    /// carry no report id: one taken before a megabyte of conversation still counts as held, another custom entry
    /// does not.
    #[tokio::test]
    async fn a_waiting_chat_holds_every_report_its_saved_session_journaled() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let file = profile.path().join("waiting.jsonl");
        let mail = |id: &str| {
            json!({"type":"custom_message","customType":MAIL_CUSTOM_TYPE,"content":"report",
                "display":true,"details":{"id":id}})
        };
        let mut lines = vec![json!({"type":"session","id":"waiting"}), mail("early-1")];
        let filler = "x".repeat(64 * 1024);
        for _ in 0..20 {
            lines.push(json!({"type":"message","message":{"role":"assistant","content":filler}}));
        }
        lines.push(
            json!({"type":"custom_message","customType":"advisor","content":"note",
            "details":{"id":"not-mail"}}),
        );
        lines.push(json!({"type":"message","message":{"role":"user","content":"earlier request"}}));
        lines.push(mail("late-1"));
        std::fs::write(
            &file,
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        for status in ["waiting", "error"] {
            ctx.with(|pool| {
                let entry = pool.entry_mut("held").unwrap();
                entry.status = status.into();
                entry.sync_local_status(
                    &json!({"statusPayload":{"status":"error","failure":{"code":"needs_account"}}}),
                );
                entry.session_file = Some(file.to_string_lossy().into_owned());
            });
            let target = Choice::new(BackendId::Omp, "target".into(), None, None);
            let change = Change::reserve(&ctx, 6, "held", target, None).unwrap();
            let (history, held) = change.snapshot().await.unwrap().unwrap();
            assert_eq!(
                history
                    .iter()
                    .filter(|m| m.content == "earlier request")
                    .count(),
                1
            );
            let mut held = held.expect("read from the saved session");
            held.sort();
            assert_eq!(held, ["early-1", "late-1"]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_switch_carries_a_report_that_arrives_after_the_first_read_exactly_once() {
        use super::super::turn::MailAdmit;
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        let lane = "switch-with-report";
        let shared = std::sync::Arc::new(std::sync::Mutex::new(Some(json!({"messages":[
            {"role":"user","content":"question"}
        ]}))));
        let _sent = sidecar::register_test_command_lane_shared(lane, shared.clone());
        ctx.name_lane("held", Some(lane.into()));
        let late = json!({"role":"custom","customType":MAIL_CUSTOM_TYPE,
            "content":"late report","details":{"id":"late"}});
        let MailAdmit::Pass(pass) = ctx.mail_admit("held", &late).await.unwrap() else {
            panic!("the report has not arrived yet");
        };
        let target = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(&ctx, 6, "held", target, None).unwrap();
        let arrival = async {
            // The paused clock only advances after the lane answered.
            tokio::time::sleep(Duration::from_millis(1)).await;
            let mut state = shared.lock().unwrap();
            let state = state.as_mut().unwrap();
            assert_eq!(state["reads"], 1);
            state["messages"].as_array_mut().unwrap().push(late.clone());
            pass.delivered(&late);
        };
        let (result, ()) = tokio::join!(biased; change.snapshot(), arrival);
        let (history, saved) = result.unwrap().unwrap();
        let held = change.left_mail(saved).await.unwrap();
        sidecar::unregister_test_lane(lane);
        assert_eq!(held, ["late"]);
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].content, "late report");
    }

    // Delay the old lane until after the first RPC deadline without sleeping
    // on the wall clock. The lane then drains both the abandoned read and any
    // retry, in order, until the switch finishes.
    async fn answer_late<T>(old: tokio::runtime::Runtime, work: impl Future<Output = T>) -> T {
        let (stop, done) = tokio::sync::oneshot::channel();
        let serve = async {
            tokio::time::sleep(Duration::from_secs(6)).await;
            tokio::task::spawn_blocking(move || old.block_on(done))
                .await
                .unwrap()
                .unwrap();
        };
        let switch = async {
            let result = work.await;
            stop.send(()).unwrap();
            result
        };
        tokio::join!(switch, serve).0
    }

    #[tokio::test(start_paused = true)]
    async fn slow_switch_keeps_a_cli_report_stored_separately_from_the_messages() {
        use crate::agent::ProviderCliKind;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        for provider in [
            ProviderCliKind::Codex,
            ProviderCliKind::ClaudeCode,
            ProviderCliKind::Antigravity,
        ] {
            switch_with_pending_report(&ctx, BackendId::ProviderCli(provider)).await;
        }
    }

    async fn switch_with_pending_report(ctx: &Ctx, backend: BackendId) {
        use crate::agent::backends::direct_api::ConversationMessage;
        use crate::agent::journal::{JournalEntry, JournalHeader, SessionMail};

        let handle = ResumeHandle::new(backend, momo_base::snowflake::next());
        let id = handle.journal_id().unwrap();
        let service = crate::agent::ipc::shared_service();
        let store = service.registry().journal_store().unwrap();
        let path = store.create_new(&JournalHeader::new(&id, backend)).unwrap();
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 1,
                    message: ConversationMessage::user("question"),
                },
            )
            .unwrap();
        let report = SessionMail {
            key: "momo-mail:note".into(),
            details: json!({"kind":"note","id":"note"}),
            content: json!("pending report"),
            wake: false,
            folded: false,
            timestamp: 2,
            accepted: false,
        };
        store.append_mail(&id, &report).unwrap();
        if backend == BackendId::ProviderCli(crate::agent::ProviderCliKind::Antigravity) {
            use std::io::Write;
            std::fs::OpenOptions::new()
                .append(true)
                .open(path)
                .unwrap()
                .write_all(br#"{"type":"message","seq":2"#)
                .unwrap();
            assert!(store.load(&id).unwrap().recovered_corrupt_tail);
        }
        assert_eq!(service.registry().persisted_messages(&handle).len(), 1);
        assert_eq!(
            service
                .registry()
                .persisted_journaled_mail(&handle)
                .unwrap(),
            ["note"]
        );
        let lane = "late-report-body";
        let old = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _sent = {
            let _old = old.enter();
            sidecar::register_test_command_lane_with_state(
                lane,
                Some(json!({
                    "messages":[{"role":"user","content":"question"}, report.message(),
                        {"role":"custom","customType":MAIL_CUSTOM_TYPE,
                         "details":{"id":"shown"},"content":"outbox will redeliver"}],
                    "journaledMail":["note"]
                })),
            )
        };
        ctx.name_lane("held", Some(lane.into()));
        ctx.with(|p| {
            let entry = &mut p.entries[0];
            entry.backend = Some(backend);
            entry.resume_handle = Some(handle);
        });
        let target = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(ctx, 6, "held", target, None).unwrap();
        let result = answer_late(old, async {
            let (history, saved) = change.snapshot().await?.unwrap();
            let held = change.left_mail(saved).await?;
            Ok::<_, Fault>((history, held))
        })
        .await;
        sidecar::unregister_test_lane(lane);
        store.delete(&id, Some(backend)).unwrap();
        let (history, held) = result.unwrap();
        assert_eq!(held, ["note"]);
        assert_eq!(
            history
                .iter()
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>(),
            ["question", "pending report"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn slow_switch_refuses_a_truncated_file_with_an_inactive_branch() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let file = profile.path().join("branches.jsonl");
        let lines = [
            json!({"type":"session","id":"original"}),
            json!({"type":"message","id":"a","message":{"role":"user","content":"old"}}),
            json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":"inactive"}}),
            json!({"type":"message","id":"c","parentId":"a","message":{"role":"assistant","content":"active"}}),
        ];
        let mut saved = lines
            .iter()
            .map(|row| format!("{row}\n"))
            .collect::<String>();
        saved.push_str(r#"{"type":"message","id":"d","parentId":"c""#);
        std::fs::write(&file, saved).unwrap();
        let old = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let lane = "unknown-active-branch";
        let _sent = {
            let _old = old.enter();
            sidecar::register_test_command_lane(lane)
        };
        ctx.name_lane("held", Some(lane.into()));
        ctx.note_draft("held", 6, "set_next_prompt_draft", false);
        ctx.with(|p| p.entries[0].session_file = Some(file.to_string_lossy().into_owned()));
        let target = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(&ctx, 6, "held", target, None).unwrap();
        let start = tokio::time::Instant::now();
        let result = change.snapshot().await;
        drop(change);
        old.shutdown_background();
        sidecar::unregister_test_lane(lane);
        assert!(
            result.is_err(),
            "cannot verify active conversation: {result:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(15));
        assert!(ctx.has_draft("held"));
        assert!(ctx.with(|p| !p.entries[0].switching_backend));
    }

    // Drive the terminal rejection through retry_quota, capture what the
    // replacement was opened with and check which lane got the continuation.
    async fn quota_handoff(id: u64, messages: Vec<Value>) -> Value {
        thread_local! {
            static HISTORY: std::cell::RefCell<Value> = const { std::cell::RefCell::new(Value::Null) };
        }
        let profile = tempfile::tempdir().unwrap();
        let registry = crate::accounts::registry_for_dir(profile.path());
        let [first, second] = super::super::turn::quota_accounts(&registry);
        let owner = crate::hub::Local {
            ask: |id, q, item| {
                let answer = if q == "switchBackend" {
                    HISTORY.replace(item["initialHistory"].clone());
                    let lane = item["accountId"].as_str().unwrap();
                    super::super::ctx_of(id)
                        .unwrap()
                        .name_lane("child", Some(lane.into()));
                    json!({"switched":true,"lane":lane})
                } else {
                    Value::Null
                };
                Box::pin(async move { Ok(answer) })
            },
            push: |_, _| {},
        };
        crate::hub::open_local(&super::super::KIND, id, &json!({}), owner).unwrap();
        let ctx = super::super::ctx_of(id).unwrap();
        let mut old = sidecar::register_test_command_lane_with_state(
            &first.id,
            Some(json!({"messages":messages})),
        );
        let mut next = sidecar::register_test_command_lane(&second.id);
        let mut entry = Entry::new(1, "child".into(), 6, "agent".into(), "ready".into());
        entry.backend = Some(first.backend);
        entry.account_id = Some(first.id.clone());
        entry.model_id = Some(first.cached_models[0].id.clone());
        entry.agent_opened = true;
        ctx.with(|pool| {
            pool.accounts_override = Some(registry);
            pool.entries.push(entry);
        });
        ctx.name_lane("child", Some(first.id.clone()));
        ctx.feed(
            "child",
            "events",
            &json!([
                {"type":"agent_start"},
                {"type":"agent_end","messages":[{"role":"assistant","stopReason":"error",
                    "errorMessage":"Your workspace is out of credits"}]}
            ]),
            false,
        )
        .await
        .unwrap();
        sidecar::unregister_test_lane(&first.id);
        sidecar::unregister_test_lane(&second.id);
        assert!(old.try_recv().is_err());
        let retry = next.try_recv().expect("the new account resumes the turn");
        assert_eq!(retry["origin"]["surface"], "continuation");
        assert!(next.try_recv().is_err());
        HISTORY.take()
    }

    #[tokio::test]
    async fn retry_quota_keeps_the_request_before_the_last_forty_replies() {
        for count in [40, 60] {
            let request = json!({"role":"user","content":"finish the report"});
            let mut rows = vec![request.clone()];
            rows.extend(
                (0..count).map(|i| json!({"role":"assistant","content":format!("reply {i}")})),
            );
            let history = quota_handoff(87200 + count, rows).await;
            assert_eq!(history.as_array().unwrap().len(), 41);
            assert_eq!(history[0], request);
            assert_eq!(history[1]["content"], format!("reply {}", count - 40));
            assert_eq!(history[40]["content"], format!("reply {}", count - 1));
        }
    }

    #[tokio::test]
    async fn retry_quota_carries_a_compacted_request() {
        let summary =
            json!({"role":"compactionSummary","summary":"Finish the report from the saved draft."});
        let history = quota_handoff(87201, vec![summary]).await;
        assert_eq!(history.as_array().unwrap().len(), 1);
        assert!(
            history[0]["content"]
                .as_str()
                .unwrap()
                .contains("Finish the report from the saved draft.")
        );
    }

    #[tokio::test]
    async fn retry_quota_marks_an_image_only_request() {
        // Inline bytes, or the address `get_messages` leaves in place of a saved picture's (#877).
        let saved = format!("momo-image:sha256:{}:4194304:3145728", "a".repeat(64));
        for (id, data) in [(87202, "c3ludGhldGlj"), (87203, saved.as_str())] {
            let image = json!({"type":"image","mimeType":"image/png","data":data});
            let history = quota_handoff(id, vec![json!({"role":"user","content":[image]})]).await;
            assert_eq!(history, json!([{"role":"user","content":"[Image]"}]));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_report_still_in_flight_explains_why_the_switch_timed_out() {
        use super::super::turn::MailAdmit;
        let (_profile, ctx) = super::super::desktop_resume::test_desktop();
        let lane = "switch-waiting-for-mail";
        let _sent = sidecar::register_test_command_lane_with_state(
            lane,
            Some(json!({"messages":[{"role":"user","content":"question"}]})),
        );
        ctx.name_lane("held", Some(lane.into()));
        let mail = json!({"details":{"id":"slow-report"}});
        let MailAdmit::Pass(pass) = ctx.mail_admit("held", &mail).await.unwrap() else {
            panic!("the report has not arrived yet");
        };
        let target = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(&ctx, 6, "held", target, None).unwrap();
        let start = tokio::time::Instant::now();
        let error = change.snapshot().await.unwrap_err();
        drop(change);
        drop(pass);
        sidecar::unregister_test_lane(lane);
        assert_eq!(start.elapsed(), RETRY_WAIT);
        assert_eq!(error.code, "busy");
        assert!(error.message.contains("report"));
        assert!(!ctx.with(|p| p.entries[0].switching_backend));
    }

    #[tokio::test(start_paused = true)]
    async fn slow_switch_never_auto_continues_tool_evidence_without_a_request() {
        let (profile, ctx) = super::super::desktop_resume::test_desktop();
        let file = profile.path().join("tools.jsonl");
        let tool = json!({"role":"toolResult","toolName":"write","content":"private"});
        std::fs::write(&file, json!({"type":"message","message":tool}).to_string()).unwrap();
        let lane = "quota-no-request";
        let old = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let mut sent = {
            let _old = old.enter();
            sidecar::register_test_command_lane_with_state(lane, Some(json!({"messages":[tool]})))
        };
        ctx.name_lane("held", Some(lane.into()));
        let token = ctx.with(|p| {
            p.entries[0].session_file = Some(file.to_string_lossy().into_owned());
            p.entries[0].begin_quota_retry()
        });
        let target = Choice::new(BackendId::Omp, "next".into(), None, None);
        let change = Change::reserve(&ctx, 6, "held", target, Some(token)).unwrap();
        let result = answer_late(old, change.snapshot()).await;
        drop(change);
        sidecar::unregister_test_lane(lane);
        assert!(result.is_err(), "no request to resume: {result:?}");
        assert!(sent.try_recv().is_err());
        let note = json!({"role":"custom","customType":MAIL_CUSTOM_TYPE,
            "details":{"kind":"note"},"content":"passive report"});
        assert!(Change::handoff(&[note.clone(), tool.clone()], true).is_err());
        let older = json!({"role":"user","content":"finished task"});
        let latest = json!({"role":"user","content":[{"type":"image"}]});
        assert!(Change::handoff(&[older, latest, note, tool], true).is_err());
        assert!(Change::handoff(&[], true).is_err());
        let empty = json!({"role":"compactionSummary","summary":"   "});
        assert!(Change::handoff(&[empty], true).is_err());
    }

    #[test]
    fn a_timed_out_switch_retries_live_and_waits_for_in_flight_mail() {
        use super::super::turn::MailAdmit;
        use tokio::runtime::Builder;

        // Keep the old runtime unresponsive through two failed attempts, then
        // let it drain its abandoned requests during the last attempt.
        let old = Builder::new_current_thread().build().unwrap();
        let pool = Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let lane = "late-switch-read";
        let state = std::sync::Arc::new(std::sync::Mutex::new(Some(json!({"messages":[
            {"role":"user","content":"stale"}
        ]}))));
        let mut sent = {
            let _old = old.enter();
            sidecar::register_test_command_lane_shared(lane, state.clone())
        };
        let owner = crate::hub::Local {
            ask: |id, q, item| {
                if q == "switchBackend" {
                    assert_eq!(
                        item["initialHistory"],
                        json!([
                            {"role":"user","content":"unsaved handoff"},
                            {"role":"user","content":"early report","attribution":"agent"},
                            {"role":"user","content":"question"},
                            {"role":"assistant","content":"answer"},
                            {"role":"user","content":"late report","attribution":"agent"}
                        ])
                    );
                    super::super::ctx_of(id)
                        .unwrap()
                        .name_lane("held", Some("replacement".into()));
                    return Box::pin(async { Ok(json!({"switched":true,"lane":"replacement"})) });
                }
                Box::pin(async { Ok(Value::Null) })
            },
            push: |_, _| {},
        };
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("old.jsonl");
        let registry = crate::accounts::registry_for_dir(profile.path());
        let account = test_account(&registry);
        let ctx = pool.block_on(async {
            crate::hub::open_local(&super::super::KIND, 872, &json!({}), owner).unwrap();
            let ctx = super::super::ctx_of(872).unwrap();
            let mut entry = Entry::new(1, "held".into(), 6, "agent".into(), "ready".into());
            entry.session_file = Some(file.to_string_lossy().into_owned());
            entry.model_id = Some("old".into());
            entry.backend = Some(BackendId::Omp);
            entry.account_id = Some("first".into());
            ctx.with(|p| p.entries.push(entry));
            ctx.name_lane("held", Some(lane.into()));
            ctx.note_draft("held", 6, "set_next_prompt_draft", false);
            let pick = || {
                let choice = Choice::new(
                    account.backend,
                    account.id.clone(),
                    Some("new".into()),
                    None,
                );
                Change::reserve(&ctx, 6, "held", choice, None).unwrap()
            };
            // With no readable conversation the original lane and draft survive.
            assert!(pick().apply(&registry).await.is_err());
            std::fs::write(
                &file,
                r#"{"type":"message","message":{"role":"user","content":"stale"}}"#,
            )
            .unwrap();
            assert!(pick().apply(&registry).await.is_err());
            assert!(ctx.has_draft("held"));
            ctx.with(|p| {
                let entry = &p.entries[0];
                assert_eq!(entry.page.lane.as_deref(), Some(lane));
                assert_eq!(entry.model_id.as_deref(), Some("old"));
                assert!(!entry.switching_backend);
            });
            let report = |id: &str| {
                json!({"role":"custom","customType":MAIL_CUSTOM_TYPE,
                "content":format!("{id} report"),"details":{"id":id}})
            };
            let late = report("late");
            let MailAdmit::Pass(pass) = ctx.mail_admit("held", &late).await.unwrap() else {
                panic!("the report has not arrived yet");
            };
            let arrival = async {
                tokio::time::sleep(READ_WAIT + Duration::from_millis(500)).await;
                *state.lock().unwrap() = Some(json!({"messages":[
                    {"role":"user","content":"unsaved handoff"},
                    report("early"),
                    {"role":"toolResult","content":"x".repeat(1 << 20)},
                    {"role":"user","content":"question"},
                    {"role":"assistant","content":"answer"},
                    late
                ]}));
                pass.delivered(&late);
            };
            let change = pick();
            let (result, ()) = answer_late(old, async {
                tokio::join!(change.apply(&registry), arrival)
            })
            .await;
            result.unwrap();
            drop(change);
            for id in ["early", "late"] {
                assert!(matches!(
                    ctx.mail_admit("held", &report(id)).await.unwrap(),
                    MailAdmit::Held(_)
                ));
            }
            assert!(matches!(
                ctx.mail_admit("held", &report("unsent")).await.unwrap(),
                MailAdmit::Pass(_)
            ));
            ctx
        });
        sidecar::unregister_test_lane(lane);
        assert!(sent.try_recv().is_err());
        assert_eq!(state.lock().unwrap().as_ref().unwrap()["reads"], 6);
        assert!(ctx.has_draft("held"));
        ctx.with(|p| {
            let entry = &p.entries[0];
            assert_eq!(entry.page.lane.as_deref(), Some("replacement"));
            assert_eq!(entry.model_id.as_deref(), Some("new"));
            assert!(!entry.switching_backend);
        });
    }

    #[tokio::test]
    async fn an_unread_conversation_refuses_and_a_reused_id_keeps_its_own_reservation() {
        let ctx = Ctx {
            out: crate::hub::Out::of(7),
            pool: Default::default(),
            channels: Default::default(),
            frames: Default::default(),
        };
        let mut entry = Entry::new(1, "held".into(), 5, "agent".into(), "error".into());
        entry.session_file = Some("/tmp/held.jsonl".into());
        ctx.with(|pool| pool.entries.push(entry));
        let guard = queue(&ctx, 5, "held", None).await.unwrap();
        let mut queued = std::pin::pin!(queue(&ctx, 5, "held", None));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(queued.as_mut().poll(&mut cx).is_pending());
        let target = || Choice::new(BackendId::Omp, "target".into(), None, None);
        let first = Change::reserve(&ctx, 5, "held", target(), None).unwrap();
        assert_eq!(first.snapshot().await.unwrap_err().message, UNREAD);
        ctx.with(|pool| {
            pool.entries[0] = Entry::new(2, "held".into(), 5, "agent".into(), "waiting".into())
        });
        let next = Change::reserve(&ctx, 5, "held", target(), None).unwrap();
        drop(guard);
        assert_eq!(queued.await.unwrap_err().code, "tab_not_found");
        assert_eq!(first.current(|_| ()).unwrap_err().code, "tab_not_found");
        drop(first);
        assert!(next.current(|entry| entry.switching_backend).unwrap());
    }
}
