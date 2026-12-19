//! The authenticated owner of a hosted tab executes its control calls. A link
//! can have delivered even if it dies without a receipt (formal/away-calls).
use super::{Ctx, Key, R, Scope, TABS, View, blocked, invalid, missing};
use crate::agentctl::service::{self, AgentControl, CallId, desktop::PORT, types::ToolOutcome};
use crate::hub::desktop::sessions_changed;
use crate::pool::{desktop_control, desktop_paired};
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
    let result = serde_json::from_value(frame["result"].clone()).map_err(|_| invalid())?;
    let opened = CALLS.with_borrow_mut(|calls| {
        let call = calls.get(&ticket).ok_or_else(blocked)?;
        if !matches!(&*call.state.borrow(), State::Handed(s) if !s.cancelled()) {
            return Err(blocked());
        }
        let call = calls.remove(&ticket).unwrap();
        call.state.send_replace(State::Answer(result));
        Ok(call.payload["toolName"] == "momo_session_open")
    })?;
    if opened && let Some(ids) = frame["children"].as_array() {
        // Only an accepted reply to this view's open supplies routes. Don't
        // parse human-readable tool output or grant access from these ids.
        TABS.with_borrow_mut(|book| {
            if let Some(v) = book.views.get_mut(key) {
                v.device_children = ids
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| (1..=128).contains(&id.len()))
                    .map(str::to_owned)
                    .collect();
            }
        });
    }
    Ok(Value::Null)
}

pub(super) fn requested_attachment(view: u64, item: &Value) -> bool {
    CALLS.with_borrow(|calls| {
        calls.iter().any(|((id, token), c)| {
            if *id != view || !matches!(&*c.state.borrow(), State::Handed(s) if !s.cancelled()) {
                return false;
            }
            let args = if token.is_number() {
                &c.payload["args"]
            } else if c.payload["toolName"] == "momo_session_send" {
                &c.payload["arguments"]
            } else {
                return false;
            };
            args["attachments"]
                .as_array()
                .is_some_and(|items| items.contains(item))
        })
    })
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
fn forwarded(rtab: &str, name: &str) -> bool {
    matches!(name, "momo_sessions" | "momo_session_open")
        && !crate::remote::devices::tab::is_item_tab(rtab)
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
fn targets_children(args: &Value, owns: impl Fn(&str) -> bool) -> bool {
    if args.get("item").is_some() || args.get("device").is_some() {
        return false;
    }
    let known = |value: &Value| {
        value.as_str().is_some_and(|id| {
            !id.starts_with('@')
                && !id.starts_with("bot:")
                && !crate::remote::devices::tab::is_item_tab(id)
                && owns(id)
        })
    };
    match (args.get("session"), args.get("sessions")) {
        (Some(id), None) => known(id),
        (None, Some(Value::Array(ids))) => !ids.is_empty() && ids.iter().all(known),
        _ => false,
    }
}

fn children(state: &service::host::HostState, tab: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    for child in &state.tabs {
        if !child.viewing
            && !child.hidden
            && child.auto_closable
            && state.parent_of(&child.tab_id) == Some(tab)
            && !crate::remote::devices::tab::is_item_tab(&child.tab_id)
        {
            ids.insert(child.tab_id.clone());
            // The controller resolves current ids before former ones.
            ids.extend(
                child
                    .former_ids
                    .iter()
                    .filter(|old| !state.tabs.iter().any(|t| t.tab_id == **old))
                    .cloned(),
            );
        }
    }
    ids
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
            && targets_children(&args, |id| {
                view.device_children.contains(id) && !ctx.with(|pool| pool.has(id))
            });
        if call.local_session.is_some() || (!forwarded(rtab, name) && !child) {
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
            return if child { Err(blocked()) } else { Ok(None) };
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

pub(in crate::pool) fn receive(ctx: &Ctx, tab: &str, payload: &Value) {
    let Some(id) = payload["id"].as_str().filter(|id| !id.is_empty()) else {
        return;
    };
    let Some(name) = payload["toolName"].as_str().filter(|s| {
        forwarded(tab, s) || (followup(s) && !crate::remote::devices::tab::is_item_tab(tab))
    }) else {
        return;
    };
    let Some((seq, peer)) = ctx.with(|p| {
        let e = p
            .entry(tab)
            .filter(|e| e.device.is_some() && !e.hosted_view)?;
        let peer = e.remote_tab()?;
        if peer.shared()
            || peer.rtab() != tab
            || e.device.as_deref() != Some(peer.device().as_str())
        {
            return None;
        }
        Some((e.seq, peer))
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
            if peer.shared()
                || !ctx.with(|p| {
                    p.entry(&tab).is_some_and(|e| {
                        e.seq == seq
                            && !e.hosted_view
                            && e.device.as_deref() == Some(peer.device().as_str())
                            && e.remote_tab()
                                .is_some_and(|t| std::sync::Arc::ptr_eq(&t, &peer))
                    })
                })
            {
                return Err(blocked());
            }
            // The host's routing cache can be stale or untrusted. Recheck
            // every target against this device's live opener relationship.
            if followup(&name) {
                let owned = children(&ctl.host.state(), &tab);
                if !targets_children(&args, |id| owned.contains(id)) {
                    return Err(blocked());
                }
            }
            let outcome = ctl.run(&tab, &name, args, Some(call)).await;
            let mut frame = json!({"type":"host_tool_result","id":key.1,"result":outcome});
            if name == "momo_session_open" {
                frame["children"] = json!(children(&ctl.host.state(), &tab));
            }
            Ok(frame)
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
            assert!(forwarded("r2", tool));
            assert!(!forwarded("item-0123456789abcdef0123456789abcdef", tool));
        }
        for tool in [
            "momo_report",
            "momo_app",
            "momo_session_stop",
            "gui_terminal_read",
            "other",
        ] {
            assert!(!forwarded("r2", tool));
        }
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

    #[test]
    fn followups_must_target_only_the_callers_real_children() {
        let state = serde_json::from_value(json!({
            "tabs":[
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
        }))
        .unwrap();
        let owned = children(&state, "parent");
        assert_eq!(owned, HashSet::from(["child".into(), "old".into()]));
        let owns = |id: &str| owned.contains(id);
        assert!(targets_children(&json!({"session":"child"}), owns));
        assert!(targets_children(&json!({"sessions":["old","child"]}), owns));
        for args in [
            json!({"session":"other"}),
            json!({"session":"@children"}),
            json!({"session":"child","device":"elsewhere"}),
            json!({"session":"child","item":"a"}),
            json!({"sessions":["child","other"]}),
            json!({"sessions":[]}),
            json!({"session":"child","sessions":["other"]}),
        ] {
            assert!(!targets_children(&args, owns), "{args}");
        }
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
