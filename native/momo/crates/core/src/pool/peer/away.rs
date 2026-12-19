//! The authenticated owner of a hosted tab executes its control calls. A link
//! can have delivered even if it dies without a receipt (formal/away-calls).
use super::{Ctx, Key, R, Scope, TABS, View, blocked, invalid, missing};
use crate::agentctl::service::{self, AgentControl, CallId, desktop::PORT, types::ToolOutcome};
use crate::hub::desktop::sessions_changed;
use crate::pool::{desktop_control, desktop_paired};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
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
        Some(Registration(HostCall { key, scope }))
    });
    async move {
        let Some(guard) = guard else { return };
        tokio::select! {
            biased;
            () = guard.0.scope.on_cancel() => {}
            () = HOST_CALL.scope(guard.0.clone(), work) => {}
        }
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
        if view.link.is_none() {
            return;
        }
        self.waiting = false;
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
    CALLS.with_borrow_mut(|calls| {
        let call = calls.get(&ticket).ok_or_else(blocked)?;
        if !matches!(&*call.state.borrow(), State::Handed(s) if !s.cancelled()) {
            return Err(blocked());
        }
        let call = calls.remove(&ticket).unwrap();
        call.state.send_replace(State::Answer(result));
        Ok(Value::Null)
    })
}

pub(super) fn requested_attachment(view: u64, item: &Value) -> bool {
    CALLS.with_borrow(|calls| {
        calls.iter().any(|((id, token), c)| {
            *id == view
                && token.is_number()
                && c.payload["args"]["attachments"]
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
        if !forwarded(rtab, name) || call.local_session.is_some() {
            return Ok(None);
        }
        if !ctx.with(|p| {
            p.entry(tab)
                .is_some_and(|e| e.device_views.contains(&view.id))
        }) {
            return Err(missing());
        }
        let payload = json!({"id":call.id,"toolName":name,"arguments":args});
        Ok(Some((device.clone(), start(view, rtab, payload)?)))
    })?;
    let Some((device, request)) = remote else {
        return Ok(ctl.run(tab, name, args, Some(call)).await);
    };
    if let Some(reply) = request.wait(notice(ctx)).await? {
        return Ok(reply);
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
    let Some(name) = payload["toolName"].as_str().filter(|s| forwarded(tab, s)) else {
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
            Ok(ctl.run(&tab, &name, args, Some(call)).await)
        }
        .await
        .unwrap_or_else(|err: crate::server::Fault| ToolOutcome {
            text: err.message,
            is_error: true,
        });
        let frame = json!({"type":"host_tool_result","id":key.1,"result":result});
        let _ = desktop_paired::answer(peer, frame).await;
        RUNNING.with_borrow_mut(|set| set.remove(&key));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(link: Option<u64>) -> View {
        View::new("hosted", crate::remote::next_id(), link, true)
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
