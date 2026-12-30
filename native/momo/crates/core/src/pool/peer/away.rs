//! The authenticated owner of a hosted tab executes its control calls. A link
//! can have delivered even if it dies without a receipt (formal/away-calls).
use super::{Ctx, Key, R, Scope, TABS, View, blocked, invalid, missing};
use crate::agentctl::service::{self, AgentControl, CallId, desktop::PORT, types::ToolOutcome};
use crate::hub::desktop::sessions_changed;
use crate::pool::{attachments, desktop_control, desktop_paired};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::sync::watch;

// A view keeps its id when the same device adopts the tab under a new rtab.
// Tool ids are strings, workerReport ids numbers. Neither is a bearer token.
type Ticket = (u64, Value);
thread_local! {
    static ACTIVE: RefCell<HashMap<(String, String), Scope>> = RefCell::default();
    static CALLS: RefCell<HashMap<Ticket, Pending>> = RefCell::default();
    static RUNNING: RefCell<HashSet<(u64,String)>> = RefCell::default();
}

#[derive(Clone)]
pub(in crate::pool) struct HostCall {
    key: (String, String),
    scope: Scope,
    executing: Cell<bool>,
}

tokio::task_local! {
    pub(in crate::pool) static HOST_CALL: HostCall;
}

struct Registration(HostCall);

impl Drop for Registration {
    fn drop(&mut self) {
        // Cancellation removed this registration already. A new lane may
        // since have reused the same tab and id.
        if !self.0.scope.cancelled() {
            let _ = ACTIVE.try_with(|calls| calls.borrow_mut().remove(&self.0.key));
            self.0.scope.cancel();
        }
    }
}

// Reserve synchronously on the frame reader, before even the first spawn
// lookup. A cancel in the very same batch must win the first poll too.
pub(in crate::pool) fn host_task<F: Future<Output = ()>>(
    tab: &str,
    id: &str,
    work: F,
) -> impl Future<Output = ()> + use<F> {
    let key = (tab.to_owned(), id.to_owned());
    let guard = ACTIVE.with_borrow_mut(|calls| {
        let std::collections::hash_map::Entry::Vacant(entry) = calls.entry(key.clone()) else {
            return None;
        };
        let scope = Scope::detached();
        entry.insert(scope.clone());
        Some(Registration(HostCall {
            key,
            scope,
            executing: Cell::new(false),
        }))
    });
    async move {
        let Some(guard) = guard else { return };
        HOST_CALL
            .scope(guard.0.clone(), async {
                tokio::pin!(work);
                tokio::select! {
                    biased;
                    () = guard.0.scope.on_cancel() => {
                        // Stop can withdraw an unsent call. Once the local controller
                        // starts it must finish the operation (e.g. prompt a new child).
                        if HOST_CALL.with(|call| call.executing.get()) {
                            work.await;
                        }
                    }
                    () = &mut work => {}
                }
            })
            .await;
    }
}

#[derive(Clone)]
enum State {
    Away,
    Handed(Scope),
    Answer(ToolOutcome),
}

struct Pending {
    tab: String,
    // The bridge cancels by the original string, never a wire receipt number.
    cancel_id: Option<String>,
    payload: Value,
    state: watch::Sender<State>,
    waiting: bool,
}

impl Pending {
    fn hand(&mut self, view: &View, rtab: &str) {
        if view.link.is_none() || matches!(*self.state.borrow(), State::Answer(_)) {
            return;
        }
        self.waiting = false;
        if self.payload["id"].is_string() && !view.host_tools {
            // A previously handed request may already have run. Never
            // turn a downgrade into a second execution on the host.
            self.state.send_replace(State::Answer(ToolOutcome {
                text:
                    "The opening device cannot answer this call. Check its state before retrying."
                        .into(),
                is_error: true,
            }));
            return;
        }
        let resent = matches!(*self.state.borrow(), State::Handed(_));
        self.state.send_replace(State::Handed(view.scope.clone()));
        let name = if self.payload["id"].is_number() {
            "workerReport"
        } else {
            self.payload["resent"] = json!(resent);
            "hostToolCall"
        };
        view.emit(rtab, name, &self.payload);
    }
}

pub(crate) fn waits_for_device(tab: &str) -> bool {
    CALLS.with_borrow(|calls| calls.values().any(|c| c.tab == tab && c.waiting))
}

// A call keeps its owner's tab even before the notice, including a call
// outside a foreground turn. A cancelled receiver no longer needs the tab.
pub(super) fn pending(view: u64) -> bool {
    CALLS.with_borrow(|calls| calls.keys().any(|(id, _)| *id == view))
}

fn change_wait(tab: &str, change: impl FnOnce(&mut HashMap<Ticket, Pending>)) {
    let before = crate::pool::waits_for_device(tab);
    CALLS.with_borrow_mut(change);
    if before != crate::pool::waits_for_device(tab) {
        sessions_changed();
    }
}

pub(super) fn replay(view: &View, rtab: &str) {
    change_wait(&view.tab, |calls| {
        for ((id, _), call) in calls {
            if *id == view.id {
                call.hand(view, rtab);
            }
        }
    });
}

pub(super) fn ended(view: &View) {
    if view.owner {
        cancel_active(&view.tab, None);
    }
    attachments::forget(view.id);
    // A thread may be tearing down both the view book and this map.
    let _ = CALLS.try_with(|calls| calls.borrow_mut().retain(|(id, _), _| *id != view.id));
}

fn cancel_active(tab: &str, id: Option<&str>) {
    let _ = ACTIVE.try_with(|calls| {
        calls.borrow_mut().retain(|(owner, key), scope| {
            if owner == tab && id.is_none_or(|id| id == key) {
                scope.cancel();
                return false;
            }
            true
        });
    });
}

pub(in crate::pool) fn cancel(tab: &str, id: Option<&str>) {
    cancel_active(tab, id);
    change_wait(tab, |calls| {
        calls.retain(|_, c| c.tab != tab || id.is_some_and(|id| c.cancel_id.as_deref() != Some(id)))
    });
}

pub(super) fn answer(key: &Key, frame: &Value) -> R<Value> {
    let view = TABS
        .with_borrow(|book| {
            let v = book
                .views
                .get(key)
                .filter(|v| v.owner && v.link.is_some())?;
            Some(v.id)
        })
        .ok_or_else(blocked)?;
    let ticket = (view, frame["id"].clone());
    let mut result: ToolOutcome =
        serde_json::from_value(frame["result"].clone()).map_err(|_| invalid())?;
    CALLS.with_borrow_mut(|calls| {
        let call = calls.get(&ticket).ok_or_else(blocked)?;
        if !matches!(&*call.state.borrow(), State::Handed(s) if !s.cancelled()) {
            return Err(blocked());
        }
        let call = calls.remove(&ticket).unwrap();
        // The other computer knows only how many files stayed here. Their names are added here.
        if let Some(note) = attachments::left_here(view, attachment_list(&ticket.1, &call.payload))
        {
            result.text.push_str("\n\n");
            result.text.push_str(&note);
        }
        call.state.send_replace(State::Answer(result));
        Ok(Value::Null)
    })
}

fn attachment_list<'a>(token: &Value, payload: &'a Value) -> &'a [Value] {
    let args = if token.is_number() {
        &payload["args"]
    } else if payload["toolName"] == "momo_session_send"
        || payload["toolName"] == "momo_room" && payload["arguments"]["action"] == "post"
    {
        &payload["arguments"]
    } else {
        return &[];
    };
    args["attachments"].as_array().map_or(&[], Vec::as_slice)
}

/// Whether a call of this view names an attachment.
pub(in crate::pool) enum Named {
    /// The call is with the device now. The id is its own session's, for progress.
    Now(Option<String>),
    /// The link is down or was just replaced. The call goes on once it is handed again.
    Later,
    No,
}

pub(super) fn named_attachment(view: u64, item: &Value) -> Named {
    CALLS.with_borrow(|calls| {
        let mut found = Named::No;
        for ((id, token), call) in calls {
            if *id != view || !attachment_list(token, &call.payload).contains(item) {
                continue;
            }
            match &*call.state.borrow() {
                State::Handed(link) if !link.cancelled() => {
                    return Named::Now(call.cancel_id.clone());
                }
                State::Handed(_) | State::Away => found = Named::Later,
                State::Answer(_) => {}
            }
        }
        found
    })
}

pub(super) fn requested_attachment(view: u64, item: &Value) -> bool {
    matches!(named_attachment(view, item), Named::Now(_))
}

/// The tool call this work runs for: its id in its own session, and what a stop of it cancels.
pub(in crate::pool) fn current() -> Option<(String, Scope)> {
    HOST_CALL
        .try_with(|call| (call.key.1.clone(), call.scope.clone()))
        .ok()
}

pub(super) fn notice(ctx: &Ctx) -> Duration {
    ctx.with(|p| p.desktop.as_ref()?.inputs["hostWaitMs"].as_u64())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(60))
}

pub(super) struct Request {
    ticket: Ticket,
    changes: watch::Receiver<State>,
}

impl Drop for Request {
    fn drop(&mut self) {
        // A cancelled waiter must not leave work to replay. Once this
        // sender is gone the ticket may already belong to a new request.
        if self.changes.has_changed().is_err() {
            return;
        }
        if let Ok(Some(call)) = CALLS.try_with(|calls| calls.borrow_mut().remove(&self.ticket))
            && call.waiting
        {
            sessions_changed();
        }
    }
}

pub(super) fn start(view: &View, rtab: &str, payload: Value) -> R<Request> {
    let caller = HOST_CALL.try_with(Clone::clone).ok();
    if caller
        .as_ref()
        .is_some_and(|c| c.scope.cancelled() || c.key.0 != view.tab)
    {
        return Err(blocked());
    }
    let ticket = (view.id, payload["id"].clone());
    let (state, changes) = watch::channel(State::Away);
    CALLS.with_borrow_mut(|calls| {
        if calls.contains_key(&ticket) {
            return Err(blocked());
        }
        let mut call = Pending {
            tab: view.tab.clone(),
            cancel_id: caller
                .map(|c| c.key.1)
                .or_else(|| payload["id"].as_str().map(str::to_owned)),
            payload,
            state,
            waiting: false,
        };
        call.hand(view, rtab);
        calls.insert(ticket.clone(), call);
        Ok(Request { ticket, changes })
    })
}

impl Request {
    // None is a local claim. Removing it and checking for a replay happen
    // in one hub turn, before the first side effect or any further await.
    pub(super) async fn wait(mut self, grace: Duration) -> R<Option<ToolOutcome>> {
        loop {
            let phase = self.changes.borrow_and_update().clone();
            if let State::Answer(result) = phase {
                return Ok(Some(result));
            }
            let timer = async {
                if let State::Handed(link) = &phase {
                    link.on_cancel().await;
                }
                tokio::time::sleep(grace).await;
            };
            tokio::select! {
                biased;
                changed = self.changes.changed() => {
                    changed.map_err(|_| missing())?;
                    continue;
                },
                () = timer => {}
            }
            if matches!(phase, State::Away) {
                CALLS
                    .with_borrow_mut(|calls| calls.remove(&self.ticket))
                    .ok_or_else(missing)?;
                return Ok(None);
            }
            let tab = CALLS
                .with_borrow(|calls| calls.get(&self.ticket).map(|c| c.tab.clone()))
                .ok_or_else(missing)?;
            change_wait(&tab, |calls| {
                if let Some(call) = calls.get_mut(&self.ticket) {
                    call.waiting = true;
                }
            });
            self.changes.changed().await.map_err(|_| missing())?;
        }
    }
}

pub(super) fn device_name(ctx: &Ctx, device: &str) -> String {
    ctx.with(|p| {
        let origin = crate::hub::desktop::paired_origin(&p.desktop.as_ref()?.profile, device)?;
        origin["name"].as_str().map(str::to_owned)
    })
    .unwrap_or_else(|| "the opening device".into())
}

// Managed tabs use their own receipt protocol. Only workerReportResult
// crosses their side channel (item.rs), never an ordinary tool result.
fn accepts(rtab: &str, name: &str) -> bool {
    matches!(name, "momo_sessions" | "momo_session_open")
        && !crate::remote::devices::tab::is_item_tab(rtab)
}

fn forwarded(rtab: &str, name: &str, args: &Value) -> bool {
    // A mirror cannot create the host's worktree. Keep the whole batch
    // together so one controller owns its reservations and results.
    if name == "momo_session_open" {
        let worktree = |s: &Value| s["worktree"] == true || s["worktree"].is_object();
        if worktree(args)
            || args["sessions"]
                .as_array()
                .is_some_and(|items| items.iter().any(worktree))
        {
            return false;
        }
    }
    accepts(rtab, name)
}

fn followup(name: &str) -> bool {
    matches!(
        name,
        "momo_session_result" | "momo_session_send" | "momo_session_stop"
    )
}

// The agent-control service still parses the request and checks permissions.
// This narrower wire path accepts only explicit child ids, never a selector,
// bot address, managed item or a request to act on some other device.
fn child_targets(args: &Value) -> Option<Vec<&str>> {
    if args.get("item").is_some() || args.get("device").is_some() {
        return None;
    }
    let ids = match (args.get("session"), args.get("sessions")) {
        (Some(id), None) => std::slice::from_ref(id),
        (None, Some(Value::Array(ids))) if !ids.is_empty() => ids.as_slice(),
        _ => return None,
    };
    ids.iter()
        .map(|value| {
            value.as_str().filter(|id| {
                !id.is_empty()
                    && !id.starts_with('@')
                    && !id.starts_with("bot:")
                    && !crate::remote::devices::tab::is_item_tab(id)
            })
        })
        .collect()
}

// A queued open has no id to announce, and a revived view has no open history.
// Only ask about full pool-minted tab ids. Titles, prefixes and known host
// sessions (including those that closed) still go to the local controller.
fn device_target(view: &View, ctl: &AgentControl, id: &str) -> bool {
    if !view.host_tools || id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let state = ctl.host.state();
    !state
        .tabs
        .iter()
        .any(|t| service::text::ids_of(t).iter().any(|known| known == id))
        && ctl.fate_of(&state, id).is_none()
}

async fn owns_targets(ctl: &AgentControl, tab: &str, args: &Value) -> bool {
    use crate::agentctl::journal::session_fates::FateState;
    use service::types::{StoredSession, Target};

    let state = ctl.host.state();
    let Some(caller) = state.tabs.iter().find(|t| t.tab_id == tab) else {
        return false;
    };
    let Some(ids) = child_targets(args) else {
        return false;
    };
    for id in ids {
        // Exact live ids take precedence over historical ids, just as in find.
        let current = state.tabs.iter().find(|t| t.tab_id == id).or_else(|| {
            state
                .tabs
                .iter()
                .find(|t| t.former_ids.iter().any(|old| old == id))
        });
        let direct = |t: &service::types::ControlTab| {
            !t.viewing
                && !t.hidden
                && state.parent_of(&t.tab_id) == Some(tab)
                && !crate::remote::devices::tab::is_item_tab(&t.tab_id)
        };
        if let Some(child) = current {
            if !direct(child) {
                return false;
            }
            // send_target reopens a saved child without the fresh worker flag.
            // An opener alone is insufficient for a manually opened session.
            if !child.auto_closable {
                let Some((path, _)) = child.saved_identity() else {
                    return false;
                };
                // A native handle can share its raw id with another provider.
                // own_closed verifies the exact handle against the old tab's id.
                let closed_id = if let Some(handle) = &child.native_handle {
                    let Some(id) = ctl
                        .fates()
                        .of(path, child.device.as_deref())
                        .filter(|f| {
                            f.state == FateState::Closed
                                && !f.session.hidden
                                && f.session.native_handle.as_ref() == Some(handle)
                        })
                        .and_then(|f| f.session.ids.into_iter().next())
                    else {
                        return false;
                    };
                    id
                } else {
                    child.tab_id.clone()
                };
                let row = StoredSession {
                    id: closed_id,
                    path: path.into(),
                    device: child.device.clone(),
                    native_handle: child.native_handle.clone(),
                    ..Default::default()
                };
                if state
                    .deleted_at_path(path, child.device.as_deref())
                    .is_some()
                    || !ctl.own_closed(&state, caller, &row)
                {
                    return false;
                }
            }
            continue;
        }
        // Do not let an arbitrary title trigger a stored-session search.
        let Some(fate) = ctl.fate_of(&state, id) else {
            return false;
        };
        let Some(path) = fate.session.path else {
            return false;
        };
        if fate.state != FateState::Closed
            || fate.session.hidden
            || service::text::saved_id_of_path(Some(&path)).as_deref() == Some(id)
        {
            return false;
        }
        let row = StoredSession {
            id: id.into(),
            path,
            device: fate.session.device,
            native_handle: fate.session.native_handle,
            ..Default::default()
        };
        if !ctl.own_closed(&state, caller, &row) {
            return false;
        }
        // Resolve exactly as send_target does. An earlier send may already
        // have reopened this file, or another live reference may shadow it.
        match ctl
            .find(&state.tabs, id, None)
            .await
            .ok()
            .and_then(|f| f.target)
        {
            Some(Target::Stored(saved))
                if !saved.hidden && saved.path == row.path && saved.device == row.device => {}
            Some(Target::Tab(held))
                if direct(&held)
                    && ctl
                        .live_tab(&state.tabs, &row)
                        .is_some_and(|t| t.tab_id == held.tab_id) => {}
            _ => return false,
        }
    }
    true
}

pub(in crate::pool) fn begin_execution() {
    let _ = HOST_CALL.try_with(|call| call.executing.set(true));
}

pub(in crate::pool) fn cancelled() -> bool {
    HOST_CALL
        .try_with(|call| call.scope.cancelled())
        .unwrap_or(false)
}

pub(in crate::pool) async fn run(
    ctx: &Ctx,
    ctl: &AgentControl,
    tab: &str,
    name: &str,
    args: Value,
    call: CallId,
) -> R<ToolOutcome> {
    let remote = TABS.with_borrow(|book| -> R<_> {
        let Some(((device, rtab), view)) = book.views.iter().find(|(_, v)| v.owner && v.tab == tab)
        else {
            return Ok(None);
        };
        let child = followup(name)
            && !crate::remote::devices::tab::is_item_tab(rtab)
            && child_targets(&args).is_some_and(|ids| {
                ids.into_iter()
                    .all(|id| !ctx.with(|pool| pool.has(id)) && device_target(view, ctl, id))
            });
        if call.local_session.is_some() || (!forwarded(rtab, name, &args) && !child) {
            return Ok(None);
        }
        if !ctx.with(|p| {
            p.entry(tab)
                .is_some_and(|e| e.device_views.contains(&view.id))
        }) {
            return Err(missing());
        }
        // Preserve the pre-handoff local path for a connected legacy device.
        if view.link.is_some() && !view.host_tools {
            return Ok(None);
        }
        let payload = json!({"id":call.id,"toolName":name,"arguments":args});
        Ok(Some((device.clone(), start(view, rtab, payload)?)))
    })?;
    let Some((device, request)) = remote else {
        begin_execution();
        return Ok(ctl.run(tab, name, args, Some(call)).await);
    };
    if let Some(reply) = request.wait(notice(ctx)).await? {
        return Ok(reply);
    }
    if followup(name) {
        // A device child cannot be looked up by this host. In particular,
        // never resolve the same string as an unrelated session here.
        return Err(crate::server::Fault::new(
            "remote_offline",
            "The device holding the child session is offline.",
        ));
    }
    let host = crate::remote::devices::naming::sole()?.name();
    let device = device_name(ctx, &device);
    let (win, seq) = ctx
        .with(|p| {
            let e = p.entry(tab)?;
            let win = e
                .viewers
                .iter()
                .find(|&&win| win > 0)
                .or_else(|| p.desktop.as_ref()?.published.iter().find(|&&win| win > 0))?;
            Some((*win, p.next_seq))
        })
        .ok_or_else(missing)?;
    ctx.attach_viewer(win, tab).await?;
    desktop_control::refresh(ctx).await?;
    begin_execution();
    let mut result = ctl.run(tab, name, args, Some(call)).await;
    if name == "momo_session_open" {
        // Keep the real opener. A child of the hidden host window also needs a
        // visible tab in the window that carried out the call.
        let children = ctx.with(|p| {
            p.entries
                .iter()
                .filter(|e| {
                    e.seq > seq && e.win_id == super::HOST && e.opened_by.as_deref() == Some(tab)
                })
                .map(|e| e.tab_id.clone())
                .collect::<Vec<_>>()
        });
        for child in children {
            ctx.attach_viewer(win, &child).await?;
        }
    }
    result.text.push_str(&format!(
        "\n({device} is away, so {host} carried this out. A session it opened is a tab on {host}.)"
    ));
    Ok(result)
}

// A view of another window's tab cannot act as that tab's opener.
pub(in crate::pool) fn owned_mirror(
    entry: &crate::pool::state::Entry,
) -> Option<std::sync::Arc<crate::remote::devices::tab::RemoteTab>> {
    let peer = entry.remote_tab()?;
    (!entry.hosted_view
        && !peer.shared()
        && peer.rtab() == entry.tab_id
        && entry.device.as_deref() == Some(peer.device().as_str()))
    .then_some(peer)
}

pub(in crate::pool) fn receive(ctx: &Ctx, tab: &str, payload: &Value) {
    let Some(id) = payload["id"].as_str().filter(|id| !id.is_empty()) else {
        return;
    };
    let Some(name) = payload["toolName"].as_str().filter(|s| {
        accepts(tab, s) || (followup(s) && !crate::remote::devices::tab::is_item_tab(tab))
    }) else {
        return;
    };
    let Some((seq, peer)) = ctx.with(|p| {
        let e = p.entry(tab)?;
        Some((e.seq, owned_mirror(e)?))
    }) else {
        return;
    };
    let key = (seq, id.to_owned());
    if !RUNNING.with_borrow_mut(|set| set.insert(key.clone())) {
        return;
    }
    let (ctx, tab, name) = (ctx.clone(), tab.to_owned(), name.to_owned());
    let args = payload["arguments"].clone();
    let call = CallId {
        id: id.to_owned(),
        resent: payload["resent"] == true,
        local_session: None,
    };
    crate::hub::spawn(async move {
        // Refresh may have yielded to a tab close or a change to a shared view.
        let result = async {
            desktop_control::refresh(&ctx).await?;
            let ctl = service::instance(PORT)?;
            if !ctx.with(|p| {
                p.entry(&tab)
                    .filter(|e| e.seq == seq)
                    .and_then(owned_mirror)
                    .is_some_and(|t| std::sync::Arc::ptr_eq(&t, &peer))
            }) {
                return Err(blocked());
            }
            // A routing decision on the host never grants child access.
            if followup(&name) && !owns_targets(&ctl, &tab, &args).await {
                return Err(blocked());
            }
            let outcome = ctl.run(&tab, &name, args, Some(call)).await;
            Ok(json!({"type":"host_tool_result","id":key.1,"result":outcome}))
        }
        .await
        .unwrap_or_else(|err: crate::server::Fault| {
            json!({"type":"host_tool_result","id":key.1,
            "result":{"text":err.message,"isError":true}})
        });
        let _ = desktop_paired::answer(peer, result).await;
        RUNNING.with_borrow_mut(|set| set.remove(&key));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(link: Option<u64>) -> View {
        let mut view = View::new("hosted", crate::remote::next_id(), link, true);
        view.host_tools = true;
        view
    }

    fn payload() -> Value {
        json!({"id":"test", "toolName":"momo_sessions","arguments":{}})
    }

    #[test]
    fn a_host_cannot_choose_another_device_control_or_bypass_report_checks() {
        for tool in ["momo_sessions", "momo_session_open"] {
            assert!(accepts("r2", tool));
            assert!(!accepts("item-0123456789abcdef0123456789abcdef", tool));
        }
        for tool in [
            "momo_report",
            "momo_app",
            "momo_session_stop",
            "momo_home_search",
            "momo_home_read",
            "momo_home_links",
            "momo_home_propose",
            "momo_recall",
            "gui_terminal_read",
            "other",
        ] {
            assert!(!accepts("r2", tool));
        }
    }

    #[test]
    fn worktree_opens_stay_on_the_host_including_the_whole_batch() {
        let sends = |args: Value| forwarded("r2", "momo_session_open", &args);
        let plain = json!({"message":"read","worktree":false});
        let tree = json!({"message":"edit","worktree":true});
        assert!(!sends(tree.clone()));
        assert!(!sends(json!({"sessions":[plain,tree]})));
        assert!(!sends(json!({"worktree":{"base":"HEAD"}})));
        assert!(sends(json!({"sessions":[plain,{"message":"check"}]})));
    }

    #[tokio::test]
    async fn stop_after_local_execution_started_does_not_abandon_the_child() {
        let mut prompted = false;
        let work = host_task("local", "open", async {
            begin_execution();
            tokio::task::yield_now().await;
            prompted = true;
        });
        tokio::join!(biased; work, async { cancel("local", Some("open")) });
        assert!(prompted);
    }

    #[tokio::test(start_paused = true)]
    async fn legacy_link_never_waits_for_an_unsupported_tool() {
        let v = View::new(
            "legacy",
            crate::remote::next_id(),
            Some(crate::remote::next_id()),
            true,
        );
        let request = start(&v, "r", payload()).unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(61),
            request.wait(Duration::from_secs(60)),
        )
        .await;
        assert!(
            result.is_ok(),
            "an old device ignores hostToolCall even on a live link"
        );
        assert!(!pending(v.id));
    }

    #[test]
    fn child_send_can_only_read_its_own_pending_attachment() {
        let mut v = view(Some(crate::remote::next_id()));
        let item = json!({"path":"declared.txt"});
        let call = json!({"id":"send","toolName":"momo_session_send",
            "arguments":{"session":"child","attachments":[item]}});
        let request = start(&v, "r", call).unwrap();
        assert!(requested_attachment(v.id, &item));
        assert!(!requested_attachment(v.id, &json!({"path":"other.txt"})));
        v.detach();
        assert!(!requested_attachment(v.id, &item));
        drop(request);
    }

    #[tokio::test(start_paused = true)]
    async fn downgrade_after_handoff_never_executes_the_call_on_the_host() {
        let mut v = view(Some(crate::remote::next_id()));
        let request = start(&v, "r", payload()).unwrap();
        v.detach();
        v.link = Some(crate::remote::next_id());
        v.scope = Scope::detached();
        v.host_tools = false;
        replay(&v, "r");
        let outcome = tokio::time::timeout(Duration::from_secs(1), request.wait(Duration::ZERO))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(outcome.is_error);
        assert!(!pending(v.id));
    }

    fn control(state: Value) -> AgentControl {
        let (events, _tx, _rx) = crate::server::Events::capture();
        let state = serde_json::from_value(state).unwrap();
        let port = crate::ports::Port::open(&events, 836014, state).unwrap();
        AgentControl::new(
            port,
            Default::default(),
            &Default::default(),
            Default::default(),
            crate::agentctl::journal::system_clock(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn reattached_view_can_ask_about_an_unknown_child_but_keeps_host_ids() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let id = momo_base::snowflake::next();
        let old = momo_base::snowflake::next();
        let closed = momo_base::snowflake::next();
        let ctl = control(json!({
            "tabs":[{"tabId":id,"status":"ready","formerIds":[old]}],
            "closedChildren":[{"path":"/child.jsonl","openedBySession":"/parent.jsonl",
                "tabIds":[closed],"closedAt":1}]
        }));
        let mut v = view(Some(2));
        let unknown = momo_base::snowflake::next();
        assert!(device_target(&v, &ctl, &unknown));
        for local in [&id, &old, &closed] {
            assert!(!device_target(&v, &ctl, local));
        }
        assert!(!device_target(&v, &ctl, "local title"));
        v.host_tools = false;
        assert!(!device_target(&v, &ctl, &unknown));
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn auto_closed_child_still_belongs_to_its_saved_opener_on_that_device() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let ctl = control(json!({
            "tabs":[
                {"tabId":"parent","status":"ready","sessionPath":"/parent.jsonl","device":"host"},
                {"tabId":"other","status":"ready","sessionPath":"/parent.jsonl","device":"other"},
                {"tabId":"foreign","status":"ready","sessionPath":"/other.jsonl","device":"host"},
                {"tabId":"again","status":"ready","sessionPath":"/again.jsonl"},
                {"tabId":"twin","status":"ready","sessionPath":"/again.jsonl","device":"elsewhere"},
                {"tabId":"manual","status":"ready","sessionPath":"/manual.jsonl"}
            ],
            "parents":{
                "again":{"callerTabId":"parent"},
                "twin":{"callerTabId":"parent"},
                "manual":{"callerTabId":"parent"}
            },
            "closedChildren":[{
                "path":"/again.jsonl","openedBySession":"/parent.jsonl","openedByDevice":"host",
                "tabIds":["reopened"],"closedAt":1
            },{
                "path":"/child.jsonl","openedBySession":"/parent.jsonl","openedByDevice":"host",
                "tabIds":["closed","former","foreign"],"closedAt":1
            }]
        }));
        for args in [
            json!({"sessions":["closed","former"],"wait":false}),
            json!({"session":"closed","message":"retry"}),
            json!({"session":"former","close":true}),
            json!({"session":"reopened","message":"after retry"}),
            // send("reopened") opened "again" from disk, without autoClosable.
            json!({"session":"again","message":"next"}),
            json!({"sessions":["again"],"wait":false}),
            json!({"session":"again","close":true}),
        ] {
            assert!(owns_targets(&ctl, "parent", &args).await, "{args}");
            assert!(!owns_targets(&ctl, "other", &args).await);
            assert!(!owns_targets(&ctl, "foreign", &args).await);
        }
        assert!(!owns_targets(&ctl, "parent", &json!({"sessions":["closed","foreign"]})).await);
        for id in ["twin", "manual"] {
            assert!(!owns_targets(&ctl, "parent", &json!({"session":id})).await);
        }
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn native_child_reopened_under_a_new_id_uses_its_exact_close_record() {
        use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
        use crate::agentctl::journal::session_fates::FatedSession;
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let handle = |kind| ResumeHandle::new(BackendId::ProviderCli(kind), "thread");
        let codex = handle(ProviderCliKind::Codex);
        let ctl = control(json!({
            "tabs":[
                {"tabId":"parent","status":"ready","sessionPath":"/parent.jsonl","device":"host"},
                {"tabId":"new","status":"ready","sessionPath":"thread","nativeHandle":codex},
                {"tabId":"other","status":"ready","sessionPath":"thread",
                 "nativeHandle":handle(ProviderCliKind::ClaudeCode)}
            ],
            "parents":{"new":{"callerTabId":"parent"},"other":{"callerTabId":"parent"}}
        }));
        let closed = FatedSession {
            ids: vec!["original".into()],
            native_handle: Some(codex),
            path: Some("thread".into()),
            opened_by_session: Some("/parent.jsonl".into()),
            opened_by_device: Some("host".into()),
            ..Default::default()
        };
        ctl.fates().closed(closed.clone(), "auto");
        for args in [
            json!({"session":"new","message":"next"}),
            json!({"sessions":["new"],"wait":false}),
            json!({"session":"new","close":true}),
        ] {
            assert!(owns_targets(&ctl, "parent", &args).await, "{args}");
        }
        assert!(!owns_targets(&ctl, "parent", &json!({"session":"other"})).await);
        ctl.fates().deleted(closed, "app", None);
        assert!(!owns_targets(&ctl, "parent", &json!({"session":"new"})).await);
        ctl.host.port().close();
    }

    #[tokio::test]
    async fn followups_must_target_only_the_callers_real_children() {
        let _guard = crate::ipc::TEST_LOCK.lock().await;
        let ctl = control(json!({
            "tabs":[
                {"tabId":"parent","status":"ready"},
                {"tabId":"child","status":"ready","autoClosable":true,"formerIds":["old","other"]},
                {"tabId":"other","status":"ready","autoClosable":true},
                {"tabId":"view","status":"ready","autoClosable":true,"viewing":true},
                {"tabId":"manual","status":"ready"},
                {"tabId":"hidden","status":"ready","autoClosable":true,"hidden":true}
            ],
            "parents":{
                "child":{"callerTabId":"parent"},
                "other":{"callerTabId":"elsewhere"},
                "view":{"callerTabId":"parent"},
                "manual":{"callerTabId":"parent"},
                "hidden":{"callerTabId":"parent"}
            }
        }));
        assert!(owns_targets(&ctl, "parent", &json!({"session":"child"})).await);
        assert!(owns_targets(&ctl, "parent", &json!({"sessions":["old","child"]})).await);
        for args in [
            json!({"session":"view"}),
            json!({"session":"manual"}),
            json!({"session":"hidden"}),
            json!({"session":"other"}),
            json!({"session":"@children"}),
            json!({"session":"child","device":"elsewhere"}),
            json!({"session":"child","item":"a"}),
            json!({"sessions":["child","other"]}),
            json!({"sessions":[]}),
            json!({"session":"child","sessions":["other"]}),
        ] {
            assert!(!owns_targets(&ctl, "parent", &args).await, "{args}");
        }
        ctl.host.port().close();
    }

    #[tokio::test(start_paused = true)]
    async fn only_never_handed_calls_can_be_claimed_and_only_once() {
        let mut v = view(None);
        let request = start(&v, "r", payload()).unwrap();
        assert!(start(&v, "r", payload()).is_err());
        assert_eq!(request.wait(Duration::from_secs(60)).await.unwrap(), None);
        v.link = Some(crate::remote::next_id());
        replay(&v, "new-rtab");
        assert!(CALLS.with_borrow(|calls| calls.is_empty()));
        assert!(!waits_for_device(&v.tab));
    }

    #[tokio::test(start_paused = true)]
    async fn a_handed_call_waits_for_the_owner_and_rejects_stale_or_duplicate_results() {
        let v = view(Some(crate::remote::next_id()));
        let request = start(&v, "r", payload()).unwrap();
        let key = ("peer".to_string(), "r".to_string());
        let frame = json!({"id":"test","result":{"text":"once","isError":false}});
        TABS.with_borrow_mut(|book| {
            book.views.insert(key.clone(), v);
            book.views.get_mut(&key).unwrap().detach();
        });
        let wait = request.wait(Duration::from_secs(60));
        tokio::pin!(wait);
        tokio::select! {
            premature = &mut wait => panic!("handed call claimed: {premature:?}"),
            _ = tokio::time::sleep(Duration::from_secs(61)) => {}
        }
        assert!(waits_for_device("hosted"));
        assert!(answer(&key, &frame).is_err());
        let new = ("peer".to_string(), "new".to_string());
        TABS.with_borrow_mut(|book| {
            let mut v = book.views.remove(&key).unwrap();
            v.link = Some(crate::remote::next_id());
            v.scope = Scope::detached();
            replay(&v, &new.1);
            book.views.insert(new.clone(), v);
        });
        assert!(!waits_for_device("hosted"));
        assert!(answer(&key, &frame).is_err());
        assert!(answer(&("other".into(), new.1.clone()), &frame).is_err());
        let mut wrong = frame.clone();
        wrong["id"] = json!("wrong");
        assert!(answer(&new, &wrong).is_err());
        assert!(answer(&new, &frame).is_ok());
        assert!(answer(&new, &frame).is_err());
        assert_eq!(wait.await.unwrap().unwrap().text, "once");
        super::super::reset();
    }

    #[tokio::test(start_paused = true)]
    async fn a_pending_call_keeps_its_own_idle_tab_until_cancelled() {
        let (_profile, ctx) = crate::pool::desktop_resume::test_desktop();
        let mut v = View::new(
            "held",
            crate::remote::next_id(),
            Some(crate::remote::next_id()),
            true,
        );
        ctx.with(|pool| {
            let e = pool.entry_mut(&v.tab).unwrap();
            e.win_id = super::super::HOST;
            e.device_views.push(v.id);
        });
        v.host_tools = true;
        let held = |v: &View| super::super::held_open(&ctx, &v.tab, v.id);
        assert!(!held(&v));
        let request = start(&v, "r", payload()).unwrap();
        v.detach();
        assert!(
            held(&v),
            "the grace check must preserve an outstanding call"
        );
        cancel(&v.tab, Some("test"));
        assert!(!held(&v));
        assert!(request.wait(Duration::ZERO).await.is_err());
        let abandoned = start(&v, "r", payload()).unwrap();
        assert!(held(&v));
        drop(abandoned);
        assert!(!held(&v));
        let replacement = start(&v, "r", payload()).unwrap();
        assert!(held(&v));
        drop(replacement);
    }

    #[tokio::test]
    async fn cancellation_before_the_first_poll_is_scoped_to_that_caller() {
        let old = host_task("a", "one", async { panic!("cancelled before lookup") });
        let mut others = Vec::new();
        let other = host_task("b", "one", async { others.push("other") });
        cancel("a", Some("one"));
        let replacement = host_task("a", "one", async { panic!("cancelled replacement") });
        old.await;
        cancel("a", Some("one"));
        replacement.await;
        other.await;
        host_task("a", "one", async { others.push("reused") }).await;
        assert_eq!(others, ["other", "reused"]);
        assert!(ACTIVE.with_borrow(|calls| calls.is_empty()));
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_and_lane_end_never_transfer_a_call_to_the_host() {
        let v = view(None);
        let request = start(&v, "r", payload()).unwrap();
        cancel(&v.tab, Some("test"));
        assert!(request.wait(Duration::ZERO).await.is_err());
        let request = start(&v, "r", payload()).unwrap();
        drop(v);
        assert!(request.wait(Duration::ZERO).await.is_err());
    }
}
