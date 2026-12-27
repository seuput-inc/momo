//! The desktop owns one stock index and owner edition and one numbered copy
//! per connected host. All reads and changes meet on the hub's existing list
//! and roster machines, so a page read cannot consume another peer's delta.
use super::*;
use crate::hub::{self, session_list, session_summaries};
use crate::ipc::{Caller, IpcContext};
use crate::remote::devices::{self, host_view, notices};
use crate::sessions::ipc::{self, peer};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::time::Instant;

const ROSTER: u64 = 8;
const OWNER: &str = "owner";
const INDEX: &str = "index:desktop";

#[derive(Default)]
pub(super) struct State {
    links: Mutex<HashMap<String, (u64, u64)>>,
    opened: Mutex<Value>,
    held: Mutex<Value>,
    projects_dirty: AtomicBool,
    refresh_timer: Mutex<Option<mpsc::Sender<Instant>>>,
    refresh: tokio::sync::Mutex<()>,
}

impl State {
    // One reader per desktop. While it is busy, retain the first deadline of the next burst.
    // A dropped reader closes its channel, so a cancelled task never leaves a timer armed.
    fn arm(&self, invalidate: impl FnOnce() + Send + 'static) -> Option<mpsc::Receiver<Instant>> {
        hub::post(invalidate);
        let mut slot = self.refresh_timer.relock();
        let at = Instant::now() + Duration::from_millis(300);
        if let Some(sender) = slot.as_ref()
            && !matches!(
                sender.try_send(at),
                Err(mpsc::error::TrySendError::Closed(_))
            )
        {
            return None;
        }
        let (send, receive) = mpsc::channel(1);
        send.try_send(at).expect("new session timer is empty");
        *slot = Some(send);
        Some(receive)
    }

    async fn begin_refresh(timer: &mut mpsc::Receiver<Instant>) -> bool {
        // Invalidate before signalling. Even a change folded in at the exact timer boundary
        // precedes this hub barrier. A later signal stays queued throughout the read.
        let _ = timer.try_recv();
        let (send, done) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let _ = send.send(());
        });
        done.await.is_ok()
    }
}

pub(crate) fn sessions_changed() {
    if let Some(svc) = active() {
        svc.events.send("desktop.sessionFacts", &Value::Null);
    }
}

pub(super) async fn request(
    events: Events,
    peer_id: String,
    method: String,
    params: Value,
) -> R<Value> {
    let svc = active()
        .filter(|svc| svc.events.same_output(&events))
        .ok_or_else(Fault::cancelled)?;
    if svc
        .links()
        .and_then(|links| links.paired_name(&peer_id))
        .is_none()
    {
        return Err(Fault::cancelled());
    }
    let ctx = svc.session_context(Some(peer_id));
    match method.as_str() {
        notices::SUMMARIES_METHOD => svc.publish_summaries(true).await,
        host_view::REMOTE_OPENED_METHOD => {
            Ok(json!({"tabs":crate::pool::ipc_remote_opened(None).await?}))
        }
        _ => peer::request(ctx, &method, params).await,
    }
}

fn summary_push(_: u64, data: Value) {
    let Some(svc) = active() else { return };
    let change = &data["delta"];
    if change.is_object() {
        svc.announce_sessions(notices::SUMMARIES_EVENT, change.clone());
        broadcast("sessions:summaries-changed", json!({"change":change}));
    } else if data["checkpoint"]["copy"].is_object() {
        broadcast(
            "sessions:summaries-changed",
            json!({"change":data["checkpoint"]["copy"]}),
        );
    }
}

impl Services {
    /// Register only on this desktop's own device set. The transport handles
    /// link-up, pin checks and forwarding, with no page or web RPC adapter.
    pub(super) fn bind_home_sessions(&self, home: &Arc<crate::home_repo::HomeRepo>) {
        let Some(links) = self.links() else { return };
        let home = Arc::downgrade(home);
        links.bind_home_binding(Arc::new(move |record, check| {
            let home = home.upgrade();
            Box::pin(async move {
                let home = home.ok_or_else(Fault::cancelled)?;
                home.exchange_binding(record, check)
                    .await
                    .map_err(|_| Fault::cancelled())
            })
        }));
    }

    pub(super) fn session_context(&self, device: Option<String>) -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "desktop.sessions".into(),
                window: None,
                conn_id: None,
                device_id: device,
                schedule_reservation_id: None,
                native_window: Some(false),
            },
            user_data: Some(self.profile.clone()),
        }
    }

    pub(super) fn open_sessions(&self, device: &str) {
        let events = self.events.clone();
        peer::bind(device, events.clone());
        hub::post(move || {
            session_list::attach(INDEX.into(), events.clone());
            session_list::attach(OWNER.into(), events.clone());
            let owner = hub::Local {
                ask: |_, _, _| {
                    Box::pin(async { Err(Fault::internal("Unexpected roster request")) })
                },
                push: summary_push,
            };
            if let Err(error) = hub::open_local(
                &session_summaries::KIND,
                ROSTER,
                &json!({"epoch":crate::web::uploads::uuid(),"debounce":300}),
                owner,
            ) {
                eprintln!(
                    "momo-core: could not open session summaries: {}",
                    error.message
                );
            }
            // A window may have read a cold list before its profile was bound.
            broadcast("sessions:changed", json!({}));
            events.send("desktop.sessionFacts", &Value::Null);
        });
    }

    fn announce_sessions(&self, event: &str, data: Value) {
        if let Some(links) = self.links() {
            links.announce(|_| true, event, data);
        }
    }

    async fn publish_summaries(&self, reply: bool) -> R<Value> {
        let _lock = self.sessions.refresh.lock().await;
        let facts = ipc::summary_facts(self.session_context(None)).await?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let result = session_summaries::publish_desktop(ROSTER, facts).map(|()| {
                if reply {
                    session_summaries::current(None)
                } else {
                    Value::Null
                }
            });
            let _ = tx.send(result);
        });
        rx.await.map_err(Fault::internal)?
    }

    fn changed(self: &Arc<Self>, pending: &mut JoinSet<()>, stock: bool) {
        let Some(mut timer) = self.sessions.arm(move || {
            if stock {
                session_list::invalidate(INDEX, false);
            }
            session_list::invalidate(OWNER, false);
        }) else {
            return;
        };
        let svc = self.clone();
        pending.spawn(async move {
            while let Some(at) = timer.recv().await {
                tokio::time::sleep_until(at).await;
                if !State::begin_refresh(&mut timer).await {
                    return;
                }
                svc.refresh_sessions().await;
            }
        });
    }

    async fn refresh_sessions(&self) {
        let _ = self.publish_summaries(false).await;
        if let Ok(tabs) = crate::pool::ipc_remote_opened(None).await
            && replace(&self.sessions.opened, &tabs)
        {
            self.announce_sessions(host_view::REMOTE_OPENED_EVENT, json!({"tabs":tabs}));
            broadcast("sessions:remote-opened-changed", tabs);
        }
        if let Ok(held) = crate::pool::ipc_held_sessions(None).await
            && replace(&self.sessions.held, &held)
        {
            broadcast("sessions:held-changed", held);
        }
        let refresh_projects = self.sessions.projects_dirty.swap(false, Ordering::AcqRel);
        if ipc::refresh_owner(self.session_context(None))
            .await
            .is_err()
        {
            // A failed scan may be temporary. No recipient may keep a
            // version that appears current when the source is unknown.
            self.announce_sessions(notices::SESSIONS_CHANGED_EVENT, Value::Null);
            broadcast("sessions:changed", json!({}));
            if refresh_projects {
                self.sessions.projects_dirty.store(true, Ordering::Release);
            }
        } else if refresh_projects {
            // Deletions share this refresh. The project service uses the current
            // index and preserves manually added or pinned folders. Its push
            // reaches the host's windows and every connected device.
            if let Err(error) = crate::routines::sidebar_projects::ipc_command(
                self.session_context(None),
                vec![json!({"action":"get"})],
            )
            .await
            {
                self.sessions.projects_dirty.store(true, Ordering::Release);
                eprintln!(
                    "momo-core: could not refresh sidebar projects: {}",
                    error.code
                );
            }
        }
    }

    pub(super) fn session_event(
        self: &Arc<Self>,
        pending: &mut JoinSet<()>,
        name: &str,
        data: &Value,
    ) {
        match name {
            "sessions.changed" | "sessions.nativeChanged" | "sessions.watching"
                if data["index"] == "desktop" =>
            {
                self.changed(pending, name != "sessions.nativeChanged");
                if name == "sessions.watching" && data["watching"] == true {
                    let events = self.events.clone();
                    pending.spawn(async move {
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        events.send("sessions.changed", &json!({"index":"desktop"}));
                    });
                }
            }
            "desktop.sessionFacts" => self.changed(pending, false),
            "desktop.sessionList" => self.list_event(data),
            "sessions.linksChanged" => {
                self.announce_sessions(notices::SESSION_LINKS_EVENT, Value::Null);
                broadcast("sessions:links-changed", json!({}));
            }
            "sessions.deleted" if data["device"].is_null() => {
                self.sessions.projects_dirty.store(true, Ordering::Release);
                // A session handed back meanwhile is here again. Its old deletion would close its tabs elsewhere.
                if data["sessionPath"]
                    .as_str()
                    .is_some_and(|path| crate::sessions::deleted::has(path, None))
                {
                    self.announce_sessions(
                        notices::SESSIONS_DELETED_EVENT,
                        json!({"paths":[data["sessionPath"]],"backend":data["backend"]}),
                    );
                }
                self.changed(pending, true);
            }
            "sessions.hostStale" => {
                if let Some(device) = data["device"].as_str() {
                    let key = format!("peer:{device}");
                    hub::post(move || session_list::invalidate(&key, true));
                }
            }
            "remote.client.state" => self.link_event(pending, data),
            "remote.client.notice" => self.client_notice(pending, data),
            _ => {}
        }
    }

    fn list_event(&self, data: &Value) {
        let Some(key) = data["key"].as_str() else {
            return;
        };
        let mut notice = json!({});
        if let Some(change) = data.get("delta") {
            notice["list"] = change.clone();
        }
        if let Some(device) = key.strip_prefix("peer:") {
            notice["device"] = json!(device);
        } else if key == OWNER {
            let delta = &data["delta"];
            let slim = serde_json::to_vec(delta).is_ok_and(|bytes| bytes.len() <= peer::PAGE_BYTES);
            self.announce_sessions(
                notices::SESSIONS_CHANGED_EVENT,
                if slim { delta.clone() } else { Value::Null },
            );
        }
        broadcast("sessions:changed", notice);
    }

    fn link_event(&self, pending: &mut JoinSet<()>, data: &Value) {
        let (Some(id), Some(device)) = (data["client"].as_u64(), data["host"]["deviceId"].as_str())
        else {
            return;
        };
        let mut links = self.sessions.links.relock();
        let key = format!("peer:{device}");
        if let Some(link) = data["link"].as_u64().filter(|_| data["state"] == "online") {
            if links.insert(device.to_owned(), (id, link)) == Some((id, link)) {
                return;
            }
            let events = self.events.clone();
            hub::post(move || session_list::attach(key, events));
            ipc::resume_handoffs(device);
            // Its notices follow changes only: what changed while the link was down is read once it is up.
            let host = device.to_owned();
            pending.spawn(async move {
                let request = json!({"request":{"action":"get"}});
                let read =
                    devices::host_call::request(&host, "host.projects.command", request, None)
                        .await
                        .and_then(|reply| crate::routines::sidebar_projects::state(&reply));
                match read {
                    Ok(state) => crate::pool::close_finished_tabs(Some(host), &state),
                    Err(fault) => {
                        eprintln!("momo-core: a host's projects were not read: {}", fault.code)
                    }
                }
            });
            broadcast("remote:accounts-changed", json!({"device":device}));
        } else {
            if links.get(device).is_none_or(|(client, _)| *client != id) {
                return;
            }
            links.remove(device);
            hub::post(move || session_list::detach(&key));
            devices::tabs::set_listed(device, vec![]);
            broadcast(
                "sessions:summaries-changed",
                json!({"device":device,"change":{"version":"offline","sessions":[]}}),
            );
        }
        broadcast("sessions:changed", json!({"device":device}));
    }

    fn client_notice(&self, pending: &mut JoinSet<()>, notice: &Value) {
        let Some(client) = notice["client"].as_u64().and_then(devices::client_of) else {
            return;
        };
        let device = client.device_id.clone();
        if self
            .sessions
            .links
            .relock()
            .get(&device)
            .is_none_or(|(id, _)| *id != client.id)
        {
            return;
        }
        let data = &notice["data"];
        match notice["kind"].as_str() {
            Some("homeRepo") => self.peer_home_changed(&device, notice),
            Some("ompUpdate") => broadcast(
                "host-omp-update:state",
                json!({"device":device,"state":data}),
            ),
            Some("schedules") => broadcast(
                "host-schedules:state",
                json!({"device":device,"state":data}),
            ),
            Some("summaries") => broadcast(
                "sessions:summaries-changed",
                json!({"device":device,"change":data}),
            ),
            Some("projects") => {
                if let Ok(state) = crate::routines::sidebar_projects::state(data) {
                    broadcast(
                        "sidebar-projects:state",
                        json!({"device":device,"state":state}),
                    );
                    crate::pool::close_finished_tabs(Some(device), &state);
                }
            }
            Some("accounts") => broadcast("remote:accounts-changed", json!({"device":device})),
            Some("sessionLinks") => broadcast("sessions:links-changed", json!({"device":device})),
            Some("sessionsChanged") => {
                let change = data.clone();
                hub::post(move || session_list::remote_change(&device, change));
            }
            Some("sessionsDeleted") => {
                let args = json!({"device":device,"paths":data["paths"],"backend":data["backend"]});
                hub::post(move || session_list::invalidate(&format!("peer:{device}"), true));
                pending.spawn(async move {
                    let _ = web::pool("closeHostDeletedSessions", args).await;
                });
            }
            _ => {}
        }
    }
}

fn replace(state: &Mutex<Value>, next: &Value) -> bool {
    let mut prior = state.relock();
    if *prior == *next {
        return false;
    }
    *prior = next.clone();
    true
}

/// The loopback tests use the same private output and desktop event pump as
/// the service under test. The caller holds the process-wide IPC test lock.
#[cfg(test)]
pub(super) struct Fixture;

#[cfg(test)]
impl Fixture {
    pub(super) fn new(
        profile: &Path,
        events: Events,
        frames: mpsc::UnboundedSender<crate::wire::Frame>,
        rx: mpsc::UnboundedReceiver<crate::wire::Frame>,
        id: u64,
    ) -> Self {
        let services = Services::new(events, profile.to_owned(), json!({}), &frames);
        services.devices.set(id).unwrap();
        let pump = tokio::spawn(services.clone().listen(rx));
        let desktop = Desktop {
            services,
            _frames: frames,
            pump,
        };
        assert!(ACTIVE.relock().replace(desktop).is_none());
        Self
    }
}

#[cfg(test)]
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(desktop) = ACTIVE.relock().take() {
            desktop.services.scope.cancel();
            desktop.pump.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::devices::routes::Loopback;

    #[tokio::test(start_paused = true)]
    async fn session_changes_during_refresh_rearm_once_without_overlapping_reads() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let state = State::default();
        let invalidated = Arc::new(AtomicUsize::new(0));
        let change = || {
            let count = invalidated.clone();
            state.arm(move || {
                count.fetch_add(1, Ordering::SeqCst);
            })
        };
        let mut timer = change().unwrap();
        let delay = Duration::from_millis(300);
        let first = Instant::now() + delay;
        assert_eq!(timer.recv().await, Some(first));
        tokio::time::advance(delay).await;
        assert!(
            change().is_none(),
            "the change at expiry joins the first read"
        );
        assert!(State::begin_refresh(&mut timer).await);
        assert_eq!(invalidated.load(Ordering::SeqCst), 2);
        assert!(
            change().is_none(),
            "a slow refresh must keep its single reader"
        );
        tokio::time::advance(delay).await;
        assert!(change().is_none());
        assert_eq!(timer.recv().await, Some(first + delay));
        assert!(State::begin_refresh(&mut timer).await);
        assert_eq!(invalidated.load(Ordering::SeqCst), 4);
        assert!(timer.is_empty());
        drop(timer);
        assert!(change().is_some(), "a cancelled reader can be replaced");
    }

    async fn publish(events: Events, rows: Value) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        hub::post(move || {
            if session_list::publication(OWNER, None).unwrap().is_null() {
                session_list::attach(OWNER.into(), events);
            }
            session_list::invalidate(OWNER, false);
            let edition = session_list::publication(OWNER, None).unwrap();
            let write = json!({"id":edition["id"],"generation":edition["generation"],
                "catalog":{"sessions":rows,"sources":{"stock":true,"live":true,"native":true}}});
            session_list::publication(OWNER, Some(write)).unwrap();
            let _ = tx.send(());
        });
        rx.await.unwrap();
    }

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            hub::post(|| session_list::detach(OWNER));
        }
    }

    #[tokio::test]
    async fn paired_accounts_announce_only_an_invalidation_from_the_watched_registry() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let dir = tempfile::tempdir().unwrap();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(dir.path(), events.clone(), web::peer_request).await;
        let _owner = Fixture::new(dir.path(), events.clone(), frames, rx, wire.id);
        let registry = crate::accounts::registry_for_dir(dir.path());
        registry.watch_desktop_catalogs(events);
        crate::accounts::ipc::notify_accounts_changed(&registry, None, Some("private-id"));
        assert_eq!(wire.event(notices::ACCOUNTS_EVENT).await, Value::Null);
    }

    #[tokio::test]
    async fn paired_list_publishes_changes_and_reconnect_reads_only_the_current_owner_edition() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let dir = tempfile::tempdir().unwrap();
        let _reset = Reset;
        let query = json!({"scope":"global","versioned":true,"page":{"offset":0}});
        let deleted = dir
            .path()
            .join("unrelated.jsonl")
            .to_string_lossy()
            .into_owned();
        let (host, version) = {
            let (events, frames, rx) = Events::capture();
            let mut wire = Loopback::open(dir.path(), events.clone(), web::peer_request).await;
            let _owner = Fixture::new(dir.path(), events.clone(), frames, rx, wire.id);
            let child = json!({"ownerDeviceId":wire.host,"path":"child","sessionRef":"child",
                "openedBySession":"parent","modified":"2026-12-10","title":"Same name","heldOnHost":true});
            let namesake = json!({"ownerDeviceId":wire.host,"path":deleted,"modified":"2026-12-09","title":"Same name"});
            publish(events.clone(), json!([child, namesake])).await;
            let first = wire.request("sessions.list", query.clone()).await;
            assert_eq!(first["ok"], true, "{first}");
            let first = &first["result"];
            assert_eq!(first["sessions"], json!([child, namesake]));
            assert_eq!(first["offset"], 0);
            let same = wire.request("sessions.list", query.clone()).await;
            assert_eq!(same["result"], *first);
            let mut closed = child;
            closed.as_object_mut().unwrap().remove("heldOnHost");
            closed["personClosedChild"] = json!(true);
            publish(events, json!([closed])).await;
            let change = wire.event(notices::SESSIONS_CHANGED_EVENT).await;
            assert_eq!(change["base"], first["version"]);
            assert_ne!(change["base"], change["version"]);
            assert_eq!(change["set"], json!([closed]));
            assert_eq!(change["remove"], json!([deleted]));
            let invalid = wire
                .request("sessions.list", json!({"device":"third","scope":"global"}))
                .await;
            assert_eq!(invalid["ok"], false);
            (wire.host.clone(), change["version"].clone())
        };
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(dir.path(), events.clone(), web::peer_request).await;
        let _owner = Fixture::new(dir.path(), events.clone(), frames, rx, wire.id);
        assert_eq!(wire.host, host);
        let whole = wire.request("sessions.list", query).await;
        let whole = &whole["result"];
        assert_eq!(whole["version"], version);
        assert_eq!(whole["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(whole["sessions"][0]["ownerDeviceId"], host);
        assert_eq!(whole["sessions"][0]["openedBySession"], "parent");
        assert_eq!(whole["sessions"][0]["personClosedChild"], true);
        let opened = wire.request("sessions.remoteOpened", json!({})).await;
        assert_eq!(opened["result"]["tabs"], json!([]));
        for (method, args) in [
            ("sessions.targets", json!({"sessions":[]})),
            ("sessions.artwork", json!({"roots":[]})),
        ] {
            assert_eq!(wire.request(method, args).await["result"], json!({}));
        }
        crate::sessions::deleted::add_of(&deleted, None, None);
        let removed = wire
            .request("sessions.deleted", json!({"paths":[deleted, "child"]}))
            .await;
        assert_eq!(removed["result"]["paths"], json!([deleted]));
        // A session handed back before its deletion was announced is here again: only the one still gone is told.
        events.send(
            "sessions.deleted",
            &json!({"sessionPath":"/s/handed-back.jsonl"}),
        );
        events.send("sessions.deleted", &json!({"sessionPath":deleted}));
        let notice = wire.event(notices::SESSIONS_DELETED_EVENT).await;
        crate::sessions::deleted::clear(&deleted);
        assert_eq!(notice["paths"], removed["result"]["paths"]);
    }

    async fn on_hub<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = tokio::sync::oneshot::channel();
        hub::post(move || {
            let _ = tx.send(run());
        });
        rx.await.unwrap()
    }

    #[tokio::test]
    async fn a_host_list_read_that_failed_does_not_hold_back_the_next_change() {
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let key = "peer:absent-host";
        let (events, _frames, mut rx) = Events::capture();
        on_hub(move || session_list::attach(key.into(), events)).await;
        let ctx = IpcContext {
            caller: Caller {
                key: "test".into(),
                window: None,
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: Some(false),
            },
            user_data: None,
        };
        let query = json!({"scope":"global","versioned":true,"device":"absent-host"});
        assert!(ipc::ipc_sessions_list(ctx, vec![query]).await.is_err());
        let after = on_hub(move || {
            session_list::remote_change("absent-host", Value::Null);
            let after = session_list::publication(key, None).unwrap();
            session_list::detach(key);
            after
        })
        .await;
        assert_eq!(after["generation"], 1);
        assert!(rx.try_recv().is_ok(), "the windows are told to read again");
    }

    // The only wakeups before the scripted host answers come from hub publications and
    // waiters handing off a failed scan. Drain both, including a retry that changes generation.
    async fn wait_for_host(mut asks: std::pin::Pin<&mut impl Future>) {
        use std::task::{Context, Wake, Waker};

        struct Woken(AtomicBool);
        impl Wake for Woken {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let woken = Arc::new(Woken(AtomicBool::new(true)));
        let waker = Waker::from(woken.clone());
        while woken.0.swap(false, Ordering::SeqCst) {
            assert!(
                asks.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            on_hub(|| ()).await;
        }
    }

    /// Two windows ask while one read is under way and that read fails: one of them reads the host again, for both, at
    /// the generation the list has by then, so a change that overtakes this read is recorded and its answer is shown.
    #[tokio::test]
    async fn an_ask_that_waited_for_a_failed_read_reads_again_at_the_newest_generation() {
        use std::cell::Cell;
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let key = "peer:retry-host";
        let change = || on_hub(|| session_list::remote_change("retry-host", Value::Null));
        // `overtaken`: the failed read had a change recorded, so its failure itself moves the generation on.
        // `replaced`: the link is replaced while the second read is under way.
        for (overtaken, replaced) in [(false, false), (true, false), (false, true), (true, true)] {
            let (events, _frames, _rx) = Events::capture();
            let link = events.clone();
            on_hub(move || session_list::attach(key.into(), link)).await;
            let (began, first_began) = tokio::sync::oneshot::channel();
            let (fail, failing) = tokio::sync::oneshot::channel::<()>();
            let first = tokio::spawn(ipc::read_shared(key, async move {
                let _ = began.send(());
                let _ = failing.await;
                Err(Fault::new("remote_timeout", "No answer"))
            }));
            first_began.await.unwrap();

            let reads = Cell::new(0);
            let (answer, answered) = tokio::sync::watch::channel(false);
            let ask = || {
                let mut answered = answered.clone();
                let reads = &reads;
                ipc::read_shared(key, async move {
                    reads.set(reads.get() + 1);
                    let _ = answered.wait_for(|answered| *answered).await;
                    Ok(json!({"hostVersion":"host.5",
                        "sessions":[{"path":"a","modified":"2026-12-09","title":"five"}]}))
                })
            };
            let mut waiting = std::pin::pin!(async { tokio::join!(ask(), ask()) });
            wait_for_host(waiting.as_mut()).await;
            assert_eq!(reads.get(), 0);
            if overtaken {
                change().await;
            }
            fail.send(()).unwrap();
            assert_eq!(first.await.unwrap().unwrap_err().code, "remote_timeout");

            // The first retry starting doesn't mean the second waiter has joined it yet.
            // If the answer gets there first, that waiter can legitimately read the next generation.
            wait_for_host(waiting.as_mut()).await;
            assert_eq!(reads.get(), 1);
            change().await;
            if replaced {
                on_hub(move || session_list::attach(key.into(), events)).await;
            }
            answer.send(true).unwrap();
            let (one, two) = waiting.await;
            let results = [one, two];
            let case = format!("overtaken {overtaken}, replaced {replaced}");
            if replaced {
                // The old link's answer is listed nowhere. The other ask may read the new link's list.
                let refused = results.iter().flat_map(|r| r.as_ref().err());
                assert_eq!(
                    refused.map(|f| f.code.to_string()).collect::<Vec<_>>(),
                    ["connection_changed"],
                    "{case}"
                );
            } else {
                for result in results {
                    assert_eq!(result.unwrap()["sessions"][0]["title"], "five", "{case}");
                }
                assert_eq!(reads.get(), 1, "one read for both: {case}");
                let after = on_hub(move || session_list::publication(key, None).unwrap()).await;
                assert_eq!(after["copy"]["sessions"][0]["title"], "five", "{case}");
                assert_eq!(
                    after["fresh"], false,
                    "the change is read once more: {case}"
                );
            }
            on_hub(move || session_list::detach(key)).await;
        }
    }
}
