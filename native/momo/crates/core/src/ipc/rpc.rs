//! Direct core IPC handlers for `rpc:command`, `rpc:command-for-tab`, `extension-ui:respond`,
//! `extension-ui:open`, `extension-ui:state`, and `extension-ui:submit-work-question`
//! The pool owns routing, startup waits, replay, stock commands, the live queue and direct GUI reads.
//! Mirror-only GUI services are collaborators of the existing pool.
//! A held prompt's `deliveryId` is settled here once per id ([`ledger`], formerly main's `delivery-ledger.ts` for these
//! two channels), including retries after the sending page went away.

mod state;

use std::time::Duration;

use serde_json::{Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::pool::{CommandTarget, PageTarget, TurnTicket};
use crate::server::Fault;
use crate::sidecar::LocalCommand;

pub(super) fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    command(ctx, args, false)
}

pub(super) fn ipc_command_for_tab(ctx: IpcContext, args: Vec<Value>) -> Handled {
    command(ctx, args, true)
}

fn command(ctx: IpcContext, args: Vec<Value>, for_tab: bool) -> Handled {
    // Only the channel selects the explicit-tab dispatcher, regardless of extra page arguments.
    let payload = args.into_iter().next().unwrap_or(Value::Null);
    if let Some(answer) = refused(&payload["command"]) {
        return Box::pin(async move { Ok(Some(answer)) });
    }
    let Some(delivery) = ledger::delivery_id(&payload["command"]) else {
        return dispatch(ctx, payload, for_tab, None);
    };
    // The page may send a held prompt again with a new request id: each try is answered under its own id.
    let page_id = payload["command"].get("id").cloned();
    let answer = ledger::deliver_once(
        &ledger::DESKTOP,
        ctx.user_data.clone().as_deref(),
        &delivery,
        dispatch(ctx, payload, for_tab, None),
    );
    Box::pin(async move {
        let mut response = answer.await?;
        if let Some(Value::Object(frame)) = &mut response {
            match page_id {
                Some(id) => frame.insert("id".into(), id),
                None => frame.remove("id"),
            };
        }
        Ok(response)
    })
}

/// Refuse before touching a lane, including an older paired host. A page cannot
/// supply the host's private symbol or turn its own fields into host authority.
fn refused(command: &Value) -> Option<Value> {
    use momo_base::control::{STANDING_SECTIONS, TURN_SCOPE};
    let kind = command["type"].as_str()?;
    let mode = match kind {
        TURN_SCOPE | STANDING_SECTIONS => {
            return Some(failure(
                command,
                "forbidden",
                format!(
                    "{kind} is sent only by Momo itself, never from a window, a page or a paired device."
                ),
            ));
        }
        "set_plan_mode" if command["enabled"] == false => return None,
        "set_plan_mode" | "get_plan_mode" | "plan_approval" => "Plan",
        "auto_mode_decide" | "auto_mode_prefetch" | "auto_mode_undo" | "auto_mode_end" => "Auto",
        _ => return None,
    };
    Some(failure(
        command,
        "mode_removed",
        format!(
            "{mode} mode was removed from Momo: set a goal (`set_goal`) or send a plain prompt instead."
        ),
    ))
}

/// A submitted turn outlives a cancelled page. The ticket protects this tab
/// through startup, preflight and the write, even before its first agent_start.
async fn local_turn(
    ctx: IpcContext,
    ticket: TurnTicket,
    command: Value,
    timeout: Duration,
) -> Result<Option<Value>, Fault> {
    let ticket = ticket.with_page_input();
    let answer = ticket
        .send(
            command.clone(),
            timeout,
            ctx.user_data,
            ctx.caller.device_id,
        )
        .await;
    let refused = match &answer {
        Ok(frame) => frame["success"] != true || frame["data"]["agentInvoked"] == false,
        Err(error) => error.code != "timeout",
    };
    ticket.finish(refused).await?;
    let mut response = match answer {
        Ok(frame) => frame,
        Err(fault)
            if matches!(
                fault.code.as_ref(),
                "timeout" | "sidecar_disconnected" | "disconnected"
            ) =>
        {
            delivery_failure(&command, fault)
        }
        Err(fault) => failure(&command, &fault.code, fault.message),
    };
    if let Some(fields) = response.as_object_mut() {
        if let Some(id) = command.get("id") {
            fields.insert("id".into(), id.clone());
        } else {
            fields.remove("id");
        }
    }
    Ok(Some(response))
}

// A host view is already resolved to a local pool owner. The wire cannot
// supply a window, override the peer id, or direct the call to a different tab.
pub(crate) async fn from_peer(
    ctx: IpcContext,
    win: i64,
    mut payload: Value,
    request_id: String,
) -> Result<Value, Fault> {
    let blocked = || {
        Fault::new(
            "remote_blocked",
            "Only the computer running this tab can issue that command",
        )
    };
    let cmd = &mut payload["command"];
    // Only the paired agent's transcript read carries this precondition. Strip
    // it here so the normal page and lane checks still see the exact command.
    let expected = match cmd
        .as_object_mut()
        .and_then(|m| m.remove("forAgentsSession"))
    {
        Some(Value::String(path)) if cmd["type"] == "get_transcript_page" && !path.is_empty() => {
            Some(path)
        }
        Some(_) => return Err(blocked()),
        None => None,
    };
    if !peer_command(cmd)
        || matches!(
            cmd["type"].as_str(),
            Some(
                "plugin_ui_consent"
                    | "get_desktop_slot"
                    | "desktop_slot_stop"
                    | "desktop_slot_retry"
                    | "desktop_slot_kill"
            )
        )
        || crate::hub::desktop::host_only(&cmd["type"])
    {
        return Err(blocked());
    }
    if let Some(response) = refused(cmd) {
        return Ok(response);
    }
    let device = ctx.caller.device_id.clone().ok_or_else(blocked)?;
    let profile = ctx.user_data.clone().ok_or_else(blocked)?;
    let held = ledger::delivery_id(cmd).map(|id| {
        format!(
            "delivery:{}",
            crate::sha256_hex(json!([device, id]).to_string().as_bytes())
        )
    });
    let original = cmd.get("id").cloned();
    let charge = held.clone().unwrap_or_else(|| format!("tab:{request_id}"));
    let metered = crate::hub::desktop::uses_model(cmd);
    let agent_page = if let Some(path) = expected {
        let tab = payload["tabId"].as_str().ok_or_else(blocked)?.to_owned();
        if !agent_page_visible(&profile, &tab, &path).await {
            return Err(blocked());
        }
        Some((tab, path))
    } else {
        None
    };
    let dir = profile.clone();
    let submit = async move {
        if metered {
            crate::hub::desktop::bots::reserve(&dir, &device, &charge, false)?;
        }
        dispatch(ctx, payload, true, Some(win)).await
    };
    let mut response = if let Some(id) = held {
        ledger::deliver_once(&ledger::DESKTOP, Some(&profile), &id, submit).await?
    } else {
        submit.await?
    }
    .unwrap_or_default();
    // A page can finish after a session switch or a change to the hidden list.
    // Never return its contents or vouch for the old session in that case.
    if let Some((tab, path)) = agent_page
        && response["success"] == true
    {
        if !agent_page_visible(&profile, &tab, &path).await {
            return Err(blocked());
        }
        response["forAgentsVerified"] = Value::String(path);
    }
    if let Some(obj) = response.as_object_mut() {
        if let Some(id) = original {
            obj.insert("id".into(), id);
        } else {
            obj.remove("id");
        }
    }
    Ok(response)
}

/// Peer requests run on the desktop hub. Read the exact file of the authenticated
/// tab, never resolve a tab from a path supplied by the peer.
async fn agent_page_visible(profile: &std::path::Path, tab: &str, path: &str) -> bool {
    crate::tools::run_pool("sessionFileOf", json!({"tab":tab}))
        .await
        .is_ok_and(|file| file == path)
        && crate::sessions::ipc::peer::hidden_paths(&profile.join("prefs.json").to_string_lossy())
            .is_ok_and(|hidden| !hidden.iter().any(|file| file == path))
}

fn dispatch(ctx: IpcContext, payload: Value, for_tab: bool, owner: Option<i64>) -> Handled {
    let turn = payload["command"]["type"]
        .as_str()
        .is_some_and(LocalCommand::is_page_turn);
    let answer = async move {
        let requested = &payload["command"];
        let target = match owner {
            Some(win) => checked_target(win, &payload, for_tab),
            None => local_target(&ctx, &payload, for_tab),
        };
        let Some((win, tab, timeout)) = target else {
            return Ok(Some(if super::tabs::pool_window(&ctx).is_none() {
                failure(requested, "no_window", "No window")
            } else {
                failure(requested, "invalid_params", "Invalid RPC tab or deadline")
            }));
        };
        let kind = requested["type"]
            .as_str()
            .ok_or_else(|| Fault::invalid_params("Expected an RPC command"))?;
        if matches!(
            kind,
            "get_desktop_slot" | "desktop_slot_stop" | "desktop_slot_retry" | "desktop_slot_kill"
        ) {
            return crate::pool::page_service(win, None, requested.clone(), timeout, for_tab)
                .await
                .map(Some);
        }
        // Account-aware set_model is the paired picker's equivalent of tabs:set-selection.
        // Its tab id belongs to the authenticated host view, never to a field of the command.
        if owner.is_some()
            && kind == "set_model"
            && !requested["accountId"].is_null()
            && let Some(tab) = tab
        {
            return Ok(Some(
                match crate::pool::peer::select_model(win, tab, requested).await {
                    Ok(()) => json!({
                        "type":"response", "command":kind, "success":true,
                        "data":{"accountId":requested["accountId"],"modelId":requested["modelId"]},
                    }),
                    Err(error) => failure(requested, &error.code, error.message),
                },
            ));
        }
        let target = crate::pool::page_target(
            None,
            win,
            tab.map(str::to_owned),
            turn.then(|| requested.clone()),
        )
        .await;
        let (tab, peer, hosted) = match target {
            Err(fault) => return startup_failure(requested, fault),
            Ok(None) => {
                return Ok(Some(failure(
                    requested,
                    "sidecar_not_connected",
                    "Sidecar not connected",
                )));
            }
            Ok(Some(PageTarget::Turn(ticket))) => {
                return local_turn(ctx, ticket, requested.clone(), timeout).await;
            }
            Ok(Some(PageTarget::Local(tab))) => (tab, false, false),
            Ok(Some(PageTarget::Hosted(tab))) => (tab, false, true),
            Ok(Some(PageTarget::Peer(tab))) => (tab, true, false),
        };
        if peer && !peer_command(requested) {
            return Ok(Some(failure(
                requested,
                "forbidden",
                "This command cannot be sent by a window.",
            )));
        }
        let result = if !peer && let Some(command) = LocalCommand::page_abort(requested) {
            let device_key = if owner.is_some() { "peer" } else { "webDevice" };
            let stop = json!({
                "command":kind, "origin": requested["origin"], "window":win,
                (device_key): ctx.caller.device_id,
                "channel": if for_tab { "rpc:command-for-tab" } else { "rpc:command" }
            });
            crate::pool::ipc_abort(win, Some(tab.clone()), stop, command, timeout).await
        } else {
            let local = LocalCommand::from_page(requested);
            let state = !peer && state::state_read(requested);
            if !hosted && (peer || turn || state || local.is_some() || peer_read(requested)) {
                let target = crate::pool::ipc_command_target(None, win, Some(tab.clone())).await;
                let target = if matches!(target, Ok(None))
                    && peer
                    && kind == "set_model"
                    && requested["accountId"].is_string()
                {
                    crate::pool::peer::waiting_account_target(win, tab.clone()).await
                } else {
                    target
                };
                match target {
                    Err(fault) => return startup_failure(requested, fault),
                    Ok(Some(CommandTarget::Local(tab, lane))) if state => {
                        state::read(win, tab, lane, requested, timeout).await
                    }
                    Ok(Some(CommandTarget::Local(_, lane))) => match local {
                        Some(command) => lane.command(command, timeout).await,
                        None => Ok(None),
                    },
                    Ok(Some(CommandTarget::Peer(peer))) => {
                        // The host owns its delivery ledger. Keep deliveryId all the
                        // way to that handle, and never retry a lost peer answer.
                        let answer = peer
                            .command(requested.clone(), payload["timeoutMs"].as_f64())
                            .await;
                        return Ok(Some(answer.unwrap_or_else(|error| {
                            if error.code == "remote_offline" {
                                failure(requested, "remote_offline", error.message)
                            } else {
                                delivery_failure(requested, Fault::new("remote", error.message))
                            }
                        })));
                    }
                    Ok(None) if turn || peer => {
                        return Ok(Some(failure(
                            requested,
                            "remote_offline",
                            "The device running this tab is offline",
                        )));
                    }
                    Ok(None) => Ok(None),
                }
            } else {
                Ok(None)
            }
        };
        let mut response = match result {
            Ok(Some(mut response)) => {
                if kind == "get_transcript_page" && response["success"] == true {
                    let own = ctx.caller.device_id.unwrap_or_else(|| {
                        if std::env::var("MOMO_TEST_VIEWER_WINDOWS").as_deref() == Ok("1") {
                            format!("window-{win}")
                        } else {
                            "host".into()
                        }
                    });
                    state::localize(&mut response, &own);
                }
                Ok(Some(response))
            }
            Err(fault) => Ok(Some(delivery_failure(requested, fault))),
            Ok(None) => crate::pool::page_service(
                win,
                Some(tab.clone()),
                requested.clone(),
                timeout,
                for_tab,
            )
            .await
            .map(Some),
        }?;
        if kind == "get_session_stats"
            && !hosted
            && let Some(reply) = response
                .as_mut()
                .filter(|r| r["success"] == true && r["data"].is_object())
            && let Some(days) = crate::pool::bot_usage(win, tab).await
        {
            reply["data"]["botUsage"] = days;
        }
        Ok(response)
    };
    if turn {
        // A closed WebView cannot strand a preparing ticket or interrupt
        // settlement after admission. Ordinary reads remain cancellable.
        Box::pin(async move { tokio::spawn(answer).await.map_err(Fault::internal)? })
    } else {
        Box::pin(answer)
    }
}

/// Native peer tabs own GUI commands too. Keep routed item messages and reserved
/// request ids off the page path even if a newer host accepts them.
fn peer_command(command: &Value) -> bool {
    if command.get("itemTab").is_some()
        || command.get("itemFirst").is_some()
        || command
            .get("id")
            .is_some_and(|id| id.as_str().is_none_or(|s| s.starts_with("gui-m-")))
    {
        return false;
    }
    match command["type"].as_str() {
        None | Some("agent_control_item_mail" | "agent_control_worker" | "agent_control_aside") => {
            false
        }
        Some(kind) if LocalCommand::is_page_abort(kind) => {
            LocalCommand::page_abort(command).is_some()
        }
        Some(
            "get_transcript_page"
            | "get_subagent_messages"
            | "get_subagent_transcript"
            | "read_image_blob",
        ) => peer_read(command),
        Some(_) => true,
    }
}

/// These reads need GUI dispatch on this computer, but a paired tab's native transport
/// already owns its journal, delta decoding and image references. No item-routing flags.
fn peer_read(command: &Value) -> bool {
    let Some(fields) = command.as_object() else {
        return false;
    };
    if fields
        .get("id")
        .is_some_and(|v| v.as_str().is_none_or(|id| id.starts_with("gui-m-")))
    {
        return false;
    }
    let arguments: &[&str] = match command["type"].as_str() {
        Some("get_transcript_page") => &["cursor", "limit", "fromEnd", "ifVersion", "imageRefs"],
        Some("get_subagent_messages" | "get_subagent_transcript") => &[
            "subagentId",
            "sessionFile",
            "fromByte",
            "firstPrompt",
            "imageRefs",
            "tails",
            "knownTail",
        ],
        Some("read_image_blob") => &["ref"],
        _ => return false,
    };
    fields
        .keys()
        .all(|key| matches!(key.as_str(), "id" | "type") || arguments.contains(&key.as_str()))
}

/// A window may address its active or an explicitly shown tab. Reject invalid deadlines before any write.
fn local_target<'a>(
    ctx: &IpcContext,
    payload: &'a Value,
    for_tab: bool,
) -> Option<(i64, Option<&'a str>, Duration)> {
    checked_target(super::tabs::pool_window(ctx)?, payload, for_tab)
}

fn checked_target(
    win: i64,
    payload: &Value,
    for_tab: bool,
) -> Option<(i64, Option<&str>, Duration)> {
    let tab = if for_tab {
        Some(payload["tabId"].as_str().filter(|tab| !tab.is_empty())?)
    } else {
        None
    };
    let timeout = match payload.get("timeoutMs") {
        None | Some(Value::Null) => crate::sidecar::COMMAND_TIMEOUT,
        Some(value) => {
            let ms = value
                .as_u64()
                .filter(|ms| (1..=i32::MAX as u64).contains(ms))?;
            Duration::from_millis(ms)
        }
    };
    Some((win, tab, timeout))
}

/// A startup failure is a known refusal. The command was never sent.
fn startup_failure(command: &Value, fault: Fault) -> Result<Option<Value>, Fault> {
    if !matches!(
        fault.code.as_ref(),
        "sidecar_not_connected" | "sidecar_not_ready"
    ) {
        return Err(fault);
    }
    let code = fault.code.clone();
    let mut frame = delivery_failure(command, fault);
    frame["code"] = Value::from(code.as_ref());
    Ok(Some(frame))
}

/// The dispatched command gets the same failure frame as dispatchRpcCommand, with its original optional page id.
fn delivery_failure(command: &Value, fault: Fault) -> Value {
    failure(command, "rpc_delivery_unknown", fault.message)
}

fn failure(command: &Value, code: &str, message: impl Into<String>) -> Value {
    let mut frame = json!({
        "type": "response", "command": command["type"], "success": false,
        "code": code, "error": message.into(),
    });
    if let Some(id) = command.get("id") {
        frame["id"] = id.clone();
    }
    frame
}

/// Exactly-once delivery of a person's held prompt on the desktop RPC channels. The renderer's outbox names each message
/// with a `deliveryId` and sends it again until it hears an answer, so a message whose answer was lost comes back with
/// the same id. The first try reaches omp; a repeat waits for that try and gets its answer, and omp never sees a second
/// copy. Only an accepted answer is kept (a refusal, a fault or a lost omp can be tried again), the newest [`KEPT`] for
/// [`KEPT_FOR`]. Accepted answers are also written to `<userData>/delivery-ledger.json`, so a replacement core (whose
/// tabs reopen the same sessions) still answers a try whose answer the lost core never sent, without a second send.
/// A paired page's and a paired computer's prompts carry their ids over their own links into main's ledger
/// (`ws-router.ts`, `host-services.ts`), which removes the id before the command reaches this channel.
mod ledger {
    use std::collections::HashMap;
    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use futures_util::future::{BoxFuture, FutureExt, Shared};
    use serde_json::{Value, json};

    use crate::server::Fault;

    pub(super) const KEPT: usize = 2000;
    pub(super) const KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);
    const FILE: &str = "delivery-ledger.json";

    pub(super) type Answer = Shared<BoxFuture<'static, Result<Option<Value>, Fault>>>;

    struct Entry {
        at: SystemTime,
        seq: u64,
        answer: Answer,
    }

    impl Entry {
        fn fresh(&self) -> bool {
            SystemTime::now()
                .duration_since(self.at)
                .map_or(true, |age| age < KEPT_FOR)
        }
    }

    #[derive(Default)]
    pub(super) struct Ledger {
        next: u64,
        entries: HashMap<String, Entry>,
        /// The record file, once read (the first held prompt with a `<userData>`).
        file: Option<PathBuf>,
    }

    /// One ledger for the core process: every tab of this computer's desktop windows shares it.
    pub(super) static DESKTOP: LazyLock<Mutex<Ledger>> = LazyLock::new(Mutex::default);
    /// One write at a time, each of the whole accepted set, so an older snapshot never lands after a newer one.
    static WRITES: Mutex<()> = Mutex::new(());

    /// The held prompt's id; any other command, or an empty id, is an ordinary command.
    pub(super) fn delivery_id(command: &Value) -> Option<String> {
        if command["type"] != "prompt" {
            return None;
        }
        command["deliveryId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    }

    fn accepted(answer: &Result<Option<Value>, Fault>) -> bool {
        matches!(answer, Ok(Some(response)) if response["success"] == true)
    }

    fn unix_ms(at: SystemTime) -> u64 {
        at.duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as u64)
    }

    impl Ledger {
        fn insert(&mut self, id: String, at: SystemTime, answer: Answer) -> u64 {
            self.next += 1;
            let seq = self.next;
            self.entries.insert(id, Entry { at, seq, answer });
            while self.entries.len() > KEPT {
                let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.seq)
                    .map(|(key, _)| key.clone())
                else {
                    break;
                };
                self.entries.remove(&oldest);
            }
            seq
        }

        /// Read the record a former core of this profile wrote, once. An unreadable record is an empty one.
        fn open(&mut self, user_data: Option<&Path>) {
            let Some(dir) = user_data else { return };
            if self.file.is_some() {
                return;
            }
            let file = dir.join(FILE);
            let rows = std::fs::read(&file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .and_then(|record| record["entries"].as_array().cloned())
                .unwrap_or_default();
            for row in rows {
                let (Some(id), Some(at)) = (row["id"].as_str(), row["at"].as_u64()) else {
                    continue;
                };
                let at = UNIX_EPOCH + Duration::from_millis(at);
                let answer = row["answer"].clone();
                if self.entries.contains_key(id) || answer["success"] != true {
                    continue;
                }
                let answer = std::future::ready(Ok(Some(answer))).boxed().shared();
                self.insert(id.to_owned(), at, answer);
            }
            self.entries.retain(|_, entry| entry.fresh());
            self.file = Some(file);
        }

        /// The accepted, fresh answers, oldest first, as the record file holds them.
        fn record(&self) -> Value {
            let mut rows: Vec<_> = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.fresh())
                .filter_map(|(id, entry)| match entry.answer.peek() {
                    Some(Ok(Some(answer))) if answer["success"] == true => {
                        let mut answer = answer.clone();
                        if let Some(frame) = answer.as_object_mut() {
                            frame.remove("id");
                        }
                        Some((
                            entry.seq,
                            json!({"id": id, "at": unix_ms(entry.at), "answer": answer}),
                        ))
                    }
                    _ => None,
                })
                .collect();
            rows.sort_by_key(|(seq, _)| *seq);
            json!({"v": 1, "entries": rows.into_iter().map(|(_, row)| row).collect::<Vec<_>>()})
        }
    }

    fn save(ledger: &'static Mutex<Ledger>) {
        let _turn = WRITES.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, record) = {
            let book = ledger.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(file) = book.file.clone() else {
                return;
            };
            (file, book.record())
        };
        let bytes = serde_json::to_vec(&record).unwrap_or_default();
        if let Err(fault) =
            crate::disk::tree::write_atomic_if(&file, &bytes, Some(0o600), 0o700, &|| true)
        {
            eprintln!(
                "momo-core: could not record a delivered prompt: {}",
                fault.message
            );
        }
    }

    /// Run `send` once per `id`: a repeat gets the first try's answer while it is accepted or still on its way. The try
    /// runs to its end even when its caller goes away, as main's promise did.
    pub(super) fn deliver_once(
        ledger: &'static Mutex<Ledger>,
        user_data: Option<&Path>,
        id: &str,
        send: impl Future<Output = Result<Option<Value>, Fault>> + Send + 'static,
    ) -> Answer {
        let mut book = ledger.lock().unwrap_or_else(PoisonError::into_inner);
        book.open(user_data);
        // A retry may arrive between the caller receiving a refusal and
        // the watcher below taking the lock to forget it.
        if let Some(known) = book.entries.get(id)
            && known.fresh()
            && known.answer.peek().is_none_or(accepted)
        {
            return known.answer.clone();
        }
        let answer = send.boxed().shared();
        let seq = book.insert(id.to_owned(), SystemTime::now(), answer.clone());
        drop(book);
        let watched = answer.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            if accepted(&watched.await) {
                let _ = tokio::task::spawn_blocking(move || save(ledger)).await;
                return;
            }
            let mut book = ledger.lock().unwrap_or_else(PoisonError::into_inner);
            if book.entries.get(&id).is_some_and(|entry| entry.seq == seq) {
                book.entries.remove(&id);
            }
        });
        answer
    }

    #[cfg(test)]
    pub(super) fn known(ledger: &Mutex<Ledger>, id: &str) -> bool {
        let book = ledger.lock().unwrap_or_else(PoisonError::into_inner);
        book.entries.get(id).is_some_and(Entry::fresh)
    }
}

pub(super) fn ipc_extension_ui_respond(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let response = &payload["response"];
        if response["type"] != "extension_ui_response" {
            return Err(Fault::new(
                "invalid_content",
                "Only an answer to the tab's request can be sent here.",
            ));
        }
        let tab = payload["tabId"].as_str().map(str::to_owned);
        crate::pool::ipc_answer(None, ctx.caller.window, tab, response.clone(), false).await?;
        Ok(None)
    })
}

fn extension_ui(ctx: IpcContext, open_requests: bool) -> Handled {
    Box::pin(async move {
        let Some(win) = ctx.caller.window else {
            return Ok(Some(Value::Array(vec![])));
        };
        Ok(Some(
            crate::pool::ipc_extension_ui(None, win, open_requests).await?,
        ))
    })
}

pub(super) fn ipc_extension_ui_open(ctx: IpcContext, _: Vec<Value>) -> Handled {
    extension_ui(ctx, true)
}

pub(super) fn ipc_extension_ui_state(ctx: IpcContext, _: Vec<Value>) -> Handled {
    extension_ui(ctx, false)
}

pub(super) fn ipc_work_question_submit(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let payload = args.first().unwrap_or(&Value::Null);
        let unopened = || Fault::new("port_error", "That work question is not open.");
        let Some(win) = ctx.caller.window else {
            return Err(unopened());
        };
        let page = ctx
            .caller
            .conn_id
            .as_deref()
            .is_some_and(|id| !id.is_empty())
            || (win > 0 && ctx.caller.native_window != Some(false));
        let tab = payload["tabId"].as_str().ok_or_else(unopened)?;
        if !page
            || !crate::pool::ipc_answer(
                None,
                Some(win),
                Some(tab.to_owned()),
                payload["response"].clone(),
                true,
            )
            .await?
        {
            return Err(unopened());
        }
        Ok(None)
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;
    use crate::ipc::Caller;

    #[test]
    fn a_page_cannot_issue_host_or_retired_mode_commands() {
        for kind in ["agent_turn_scope", "standing_sections_set"] {
            let answer = refused(&json!({"type":kind,"id":"x","hostIssued":true})).unwrap();
            assert_eq!(answer["id"], "x");
            assert_eq!(answer["code"], "forbidden");
        }
        for kind in [
            "get_plan_mode",
            "set_plan_mode",
            "plan_approval",
            "auto_mode_decide",
            "auto_mode_prefetch",
            "auto_mode_undo",
            "auto_mode_end",
        ] {
            assert_eq!(
                refused(&json!({"type":kind})).unwrap()["code"],
                "mode_removed"
            );
        }
        assert!(refused(&json!({"type":"set_plan_mode","enabled":false})).is_none());
        assert!(refused(&json!({"type":"prompt","message":"ok"})).is_none());
    }

    fn ctx(window: Option<i64>, conn_id: Option<&str>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: match conn_id {
                    Some(id) => format!("c{id}"),
                    None => format!("w{}", window.unwrap_or(0)),
                },
                window,
                conn_id: conn_id.map(str::to_owned),
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        }
    }

    #[test]
    fn paired_gui_and_state_commands_must_not_select_an_internal_route() {
        for kind in ["get_state", "get_providers", "login", "prompt", "abort"] {
            let request = json!({"type":kind,"id":"page-1"});
            assert!(peer_command(&request));
            for key in ["itemFirst", "itemTab", "id"] {
                let mut forged = request.clone();
                forged[key] = json!("gui-m-1");
                assert!(!peer_command(&forged));
            }
        }
        for kind in [
            "agent_control_item_mail",
            "agent_control_worker",
            "agent_control_aside",
        ] {
            assert!(!peer_command(&json!({"type":kind})));
        }
        assert!(!peer_command(
            &json!({"type":"read_image_blob","origin":"forged"})
        ));
    }

    #[test]
    fn paired_stops_use_the_same_shape_as_local_stops() {
        for kind in ["abort", "abort_and_restore_queue"] {
            assert!(peer_command(
                &json!({"type":kind,"origin":{"surface":"stop-button"}})
            ));
            assert!(!peer_command(&json!({"type":kind,"sessionPath":"/other"})));
            assert!(!peer_command(
                &json!({"type":kind,"origin":{"surface":false}})
            ));
        }
    }

    #[test]
    fn peer_transcript_reads_do_not_admit_dispatcher_or_item_commands() {
        for command in [
            json!({"type":"get_transcript_page","fromEnd":true,"limit":42,"id":"r"}),
            json!({"type":"get_subagent_messages","fromByte":20,"sessionFile":"s"}),
            json!({"type":"get_subagent_transcript","subagentId":"sub"}),
            json!({"type":"read_image_blob","ref":"blob:sha256:..."}),
        ] {
            assert!(peer_read(&command));
            for extra in ["itemTab", "itemFirst", "origin", "id"] {
                let mut invalid = command.clone();
                invalid[extra] = json!("gui-m-1");
                assert!(!peer_read(&invalid));
            }
        }
        for kind in [
            "switch_session",
            "get_state",
            "prompt",
            "agent_turn_scope",
            "abort",
        ] {
            assert!(!peer_read(&json!({"type":kind})));
        }
    }

    #[tokio::test]
    async fn paired_agent_pages_require_the_current_visible_session_on_every_read() {
        // The hub reserves desktop instance zero for the process lifetime. The
        // existing peer loopback also opens it, so give this fixture its own hub.
        const CHILD: &str = "MOMO_TEST_PEER_TRANSCRIPT";
        let profile = tempfile::tempdir().unwrap();
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "ipc::rpc::tests::paired_agent_pages_require_the_current_visible_session_on_every_read"])
                .env(CHILD, "1")
                .env("MOMO_TEST_MOMO_HOME", profile.path())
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
        let prefs = profile.path().join("prefs.json");
        let (events, _keep, _frames) = crate::server::Events::capture();
        let mut seen = crate::pool::peer::test_owner(events, profile.path().into()).await;
        let mut host = ctx(None, None);
        host.user_data = Some(profile.path().into());
        host.caller.device_id = Some("paired".into());
        let send = |command: Value| {
            // A real peer request enters from the desktop pool's hub thread.
            let host = host.clone();
            let (tx, rx) = tokio::sync::oneshot::channel();
            crate::hub::post(move || {
                crate::hub::spawn(async move {
                    let payload = json!({"tabId":"paired-holder","command":command});
                    let _ = tx.send(from_peer(host, 7, payload, "read".into()).await);
                });
            });
            async move { rx.await.unwrap() }
        };
        let path = "/test/held.jsonl";
        let page = json!({"type":"get_transcript_page","id":"p1","fromEnd":true,"limit":8,"imageRefs":true});
        let mut marked = page.clone();
        marked["forAgentsSession"] = json!(path);
        assert!(!peer_command(&marked));
        let reply = send(marked.clone()).await.unwrap();
        assert_eq!(reply["success"], true);
        assert_eq!(reply["id"], "p1");
        assert_eq!(reply["forAgentsVerified"], path);
        assert_eq!(seen.try_recv().unwrap(), json!({"gui":true,"command":page}));

        // Fail closed if the host can no longer read its visibility settings.
        std::fs::create_dir(&prefs).unwrap();
        assert_eq!(
            send(marked.clone()).await.unwrap_err().code,
            "remote_blocked"
        );
        std::fs::remove_dir(&prefs).unwrap();

        for (key, value) in [
            ("forAgentsSession", Value::Null),
            ("forAgentsSession", json!(true)),
            ("forAgentsSession", json!("")),
            ("forAgentsSession", json!("/test/previous.jsonl")),
            ("type", json!("get_state")),
            ("type", json!("get_settings_schema")),
            ("type", json!("read_image_blob")),
            ("type", json!("agent_control_item_mail")),
            ("type", json!("agent_control_worker")),
            ("type", json!("agent_control_aside")),
            ("itemTab", json!("other")),
            ("itemFirst", json!(false)),
            ("id", json!("gui-m-1")),
            ("forAgentsVerified", json!(path)),
        ] {
            let mut invalid = marked.clone();
            invalid[key] = value;
            assert_eq!(send(invalid).await.unwrap_err().code, "remote_blocked");
        }
        assert!(seen.try_recv().is_err());
        // The host checks older pages again even after one succeeded.
        let older = json!({"type":"get_transcript_page","cursor":"older","limit":8,"forAgentsSession":path});
        let reply = send(older.clone()).await.unwrap();
        assert_eq!(reply["forAgentsVerified"], path);
        assert_eq!(
            seen.try_recv().unwrap()["command"],
            json!({"type":"get_transcript_page","cursor":"older","limit":8})
        );
        crate::prefs::set(
            prefs.to_str().unwrap(),
            "sidebar.agentHidden",
            json!([path]),
        )
        .unwrap();
        assert_eq!(send(older).await.unwrap_err().code, "remote_blocked");
        assert_eq!(send(marked).await.unwrap_err().code, "remote_blocked");
        assert!(seen.try_recv().is_err());

        // Hiding a session from agents does not hide it from its paired viewer.
        let viewer = send(page.clone()).await.unwrap();
        assert_eq!(viewer["success"], true);
        assert!(viewer.get("forAgentsVerified").is_none());
        assert_eq!(seen.try_recv().unwrap()["command"], page);
        crate::pool::peer::test_close().await;
    }

    #[test]
    fn local_target_takes_its_target_from_the_channel_and_its_window_from_the_shell() {
        let page = ctx(Some(3), None);
        let payload = json!({"command":{"type":"get_messages","id":"same-in-two-windows"}, "tabId":"background"});
        assert_eq!(
            local_target(&page, &payload, false),
            Some((3, None, crate::sidecar::COMMAND_TIMEOUT))
        );
        assert_eq!(
            local_target(&page, &payload, true),
            Some((3, Some("background"), crate::sidecar::COMMAND_TIMEOUT))
        );
        for tab in [Value::Null, json!(false), json!("")] {
            let mut invalid = payload.clone();
            invalid["tabId"] = tab;
            assert!(local_target(&page, &invalid, true).is_none());
        }
        let mut synthetic = page.clone();
        synthetic.caller.native_window = Some(false);
        assert_eq!(local_target(&synthetic, &payload, false).unwrap().0, 3);
        let mut expired = ctx(Some(-93_202), Some("closed"));
        expired.caller.device_id = Some("former-device".into());
        for caller in [expired, ctx(Some(3), Some("conn")), ctx(None, None)] {
            assert!(local_target(&caller, &payload, false).is_none());
        }
    }

    #[test]
    fn local_target_refuses_nonstandard_timers() {
        let page = ctx(Some(4), None);
        let mut payload = json!({"command":{"type":"get_messages"}, "timeoutMs":123});
        assert_eq!(
            local_target(&page, &payload, false),
            Some((4, None, Duration::from_millis(123)))
        );
        for ms in [
            json!(-1),
            json!(0),
            json!(1.5),
            json!(2_147_483_648u64),
            json!("123"),
        ] {
            payload["timeoutMs"] = ms;
            assert!(local_target(&page, &payload, false).is_none());
        }
    }

    #[test]
    fn a_dispatched_delivery_failure_keeps_its_page_id_and_reports_the_deadline() {
        let expected = json!({"id":"request","type":"response","command":"cycle_thinking_level",
            "success":false,"code":"rpc_delivery_unknown","error":"RPC timeout (123ms): cycle_thinking_level"});
        assert_eq!(
            delivery_failure(
                &json!({"type":"cycle_thinking_level", "id":"request"}),
                Fault::new("timeout", "RPC timeout (123ms): cycle_thinking_level"),
            ),
            expected,
        );
        let disconnected = delivery_failure(
            &json!({"type":"abort_retry"}),
            Fault::new("sidecar_disconnected", "Sidecar disconnected"),
        );
        assert!(disconnected.get("id").is_none());
        assert_eq!(disconnected["error"], "Sidecar disconnected");
    }

    fn fresh_ledger() -> &'static std::sync::Mutex<ledger::Ledger> {
        Box::leak(Box::default())
    }

    #[test]
    fn only_a_prompt_with_an_id_is_a_held_delivery() {
        assert_eq!(
            ledger::delivery_id(&json!({"type":"prompt","deliveryId":"d1"})),
            Some("d1".into())
        );
        for command in [
            json!({"type":"prompt"}),
            json!({"type":"prompt","deliveryId":""}),
            json!({"type":"prompt","deliveryId":7}),
            json!({"type":"steer","deliveryId":"d1"}),
            Value::Null,
        ] {
            assert_eq!(ledger::delivery_id(&command), None, "{command}");
        }
    }

    #[tokio::test]
    async fn a_repeat_waits_for_the_first_try_and_omp_sees_one_copy() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let book = fresh_ledger();
        let sends = Arc::new(AtomicUsize::new(0));
        let (release, released) = tokio::sync::oneshot::channel::<()>();
        let first = {
            let sends = Arc::clone(&sends);
            ledger::deliver_once(book, None, "d", async move {
                sends.fetch_add(1, Ordering::SeqCst);
                released.await.ok();
                Ok(Some(json!({"type":"response","success":true})))
            })
        };
        let repeat = {
            let sends = Arc::clone(&sends);
            ledger::deliver_once(book, None, "d", async move {
                sends.fetch_add(1, Ordering::SeqCst);
                Ok(None)
            })
        };
        release.send(()).unwrap();
        let ok = Some(json!({"type":"response","success":true}));
        assert_eq!(first.await.unwrap(), ok);
        assert_eq!(repeat.await.unwrap(), ok);
        // An accepted answer stays: a later try (its answer lost on the way back) gets it without a send.
        tokio::task::yield_now().await;
        assert!(ledger::known(book, "d"));
        let later = ledger::deliver_once(book, None, "d", async { Ok(None) });
        assert_eq!(later.await.unwrap(), ok);
        assert_eq!(sends.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_refused_or_failed_try_is_forgotten_and_can_be_sent_again() {
        let book = fresh_ledger();
        let refused =
            json!({"type":"response","success":false,"error":"Sidecar not ready (starting)"});
        let answer = refused.clone();
        assert_eq!(
            ledger::deliver_once(book, None, "r", async move { Ok(Some(answer)) })
                .await
                .unwrap(),
            Some(refused)
        );
        let fault = ledger::deliver_once(book, None, "f", async { Err(Fault::new("x", "lost")) });
        assert_eq!(fault.await.unwrap_err().code, "x");
        for _ in 0..10 {
            if !ledger::known(book, "r") && !ledger::known(book, "f") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(!ledger::known(book, "r") && !ledger::known(book, "f"));
        let ok = Some(json!({"success":true}));
        let again = ok.clone();
        assert_eq!(
            ledger::deliver_once(book, None, "r", async move { Ok(again) })
                .await
                .unwrap(),
            ok
        );
    }

    #[tokio::test]
    async fn a_replacement_core_still_answers_an_accepted_delivery_without_sending_it() {
        let dir = std::env::temp_dir().join(format!(
            "momo-delivery-ledger-{}-{}",
            std::process::id(),
            // A number: `SystemTime`'s Debug form holds `:`, which no Windows file name may.
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let lost = fresh_ledger();
        let ok = json!({"id":"try-1","type":"response","command":"prompt","success":true});
        let answer = ok.clone();
        ledger::deliver_once(lost, Some(&dir), "kept", async move { Ok(Some(answer)) })
            .await
            .unwrap();
        let refused = ledger::deliver_once(lost, Some(&dir), "refused", async {
            Ok(Some(json!({"success":false})))
        });
        refused.await.unwrap();
        let file = dir.join("delivery-ledger.json");
        for _ in 0..200 {
            if std::fs::read(&file).is_ok_and(|bytes| !bytes.is_empty()) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let record: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let rows = record["entries"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], "kept");
        assert!(rows[0]["answer"].get("id").is_none());

        let next = fresh_ledger();
        let resent = ledger::deliver_once(next, Some(&dir), "kept", async {
            panic!("an accepted delivery was sent again")
        });
        assert_eq!(
            resent.await.unwrap(),
            Some(json!({"type":"response","command":"prompt","success":true}))
        );
        assert!(!ledger::known(next, "refused"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn the_ledger_keeps_only_the_newest_deliveries() {
        let book = fresh_ledger();
        for n in 0..=ledger::KEPT {
            // The tries run on in their own tasks; only the record matters here.
            drop(ledger::deliver_once(
                book,
                None,
                &format!("k{n}"),
                std::future::pending(),
            ));
        }
        assert!(!ledger::known(book, "k0"));
        assert!(ledger::known(book, "k1"));
        assert!(ledger::known(book, &format!("k{}", ledger::KEPT)));
    }

    #[tokio::test]
    async fn a_held_prompt_replay_preserves_each_page_id() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let id = "rpc-test-held";
        let answer = ledger::deliver_once(&ledger::DESKTOP, None, id, async {
            Ok(Some(
                json!({"type":"response","success":true,"command":"prompt","id":"first"}),
            ))
        });
        assert_eq!(answer.await.unwrap().unwrap()["id"], "first");
        for page in ["retry-1", "retry-2"] {
            let held = json!({"tabId":"t1","command":{"id":page,"type":"prompt","message":"hi","deliveryId":id}});
            let response = ipc_command_for_tab(ctx(None, None), vec![held])
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response["id"], page);
            assert_eq!(response["success"], true);
        }
    }

    #[tokio::test]
    async fn extension_ui_channels_require_a_live_owner() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let invalid = ipc_extension_ui_respond(
            ctx(Some(3), None),
            vec![json!({"response": {"id": "untracked-ipc-test"}})],
        );
        assert_eq!(invalid.await.unwrap_err().code, "invalid_content");
        let response =
            json!({"type": "extension_ui_response", "id": "untracked-ipc-test", "confirmed": true});
        assert_eq!(
            ipc_extension_ui_respond(ctx(None, None), vec![json!({"response":response})])
                .await
                .unwrap(),
            None
        );

        for read in [ipc_extension_ui_open, ipc_extension_ui_state] {
            assert_eq!(
                read(ctx(None, None), vec![]).await.unwrap(),
                Some(json!([]))
            );
        }
        let answer = json!({"response": response, "tabId": "missing-tab"});
        assert_eq!(
            ipc_extension_ui_respond(ctx(Some(3), None), vec![answer.clone()])
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            ipc_work_question_submit(ctx(Some(3), None), vec![answer])
                .await
                .unwrap_err()
                .message,
            "That work question is not open."
        );
    }
}

#[cfg(all(test, unix))]
mod native_chat;
