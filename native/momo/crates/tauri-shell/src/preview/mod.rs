mod accessibility;
pub(crate) mod cleanup;
mod commands;
mod contexts;
mod dialogs;
mod electron_input;
mod events;
mod frame_scope;
mod frames;
mod initialize;
mod input;
mod input_scale;
#[cfg(any(windows, test))]
pub(super) mod media;
mod navigation;
mod page_asks;
pub(crate) mod profiles;
pub(crate) mod routing;
pub(crate) mod stream;
mod surface;
pub(crate) mod tabs;
mod target;
mod text_queries;
pub(crate) mod vault;
mod view;

pub(crate) use profiles::profile_browser;

use crate::preview_surface as native;
use crate::wire::WireError;
use crate::{
    host::Call,
    native_sink,
    registry::{Identity, Kind},
    runtime, wc_event, wc_state,
};
use serde_json::{Value, json};
use shell_preview::{
    AuthChallenge, Browser, Credentials, LaunchConfig, Navigation, NavigationHandler, Page,
    Viewport,
};
use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};

/// The longest a DevTools page's close waits for Chromium to drop its frontend.
const DEVTOOLS_CLOSE_WAIT: Duration = Duration::from_secs(5);

struct Document {
    frame: Option<String>,
    loader: Option<String>,
    main_world: contexts::MainWorld,
    refresh: Option<tokio::task::AbortHandle>,
    title_revision: u64,
    watches: HashSet<String>,
    debugger: Option<String>,
    viewport: Viewport,
    painting: bool,
    fps: u32,
    frame_pixels: Option<frames::Pixels>,
    /// CDP frame swap time (seconds since Unix epoch) before which a cast predates our refresh.
    paint_after: Option<f64>,
    native_geometry: Option<native::FrameGeometry>,
    last_paint: Option<Instant>,
    pending_ack: Option<i64>,
    navigation: navigation::Pending,
    last_failure: Option<(u64, String)>,
    layout: Option<ViewLayout>,
    marked: Option<native::TextRange>,
    selection: native::TextRange,
    text_target: Option<Arc<frame_scope::FocusedTarget>>,
    native_contexts: contexts::BindingContexts,
}
struct ViewLayout {
    bounds: native::Rect,
    visible: bool,
}
struct Entry {
    page: Arc<Page>,
    /// The browser the page lives in: the shared ephemeral one, or its persistent profile's own.
    browser: Arc<Browser>,
    partition: String,
    /// The Preview panel explicitly selects its policy. Other shell clients keep their own listeners.
    panel: Option<routing::Panel>,
    /// The actual BrowserContext this page lives in: a per-page one for an `omp-visual` partition,
    /// otherwise the partition's shared canonical context.
    context: shell_preview::Partition,
    /// The page whose DevTools this page is (`webPreferences.inspect`): it lives in that page's context, which it
    /// never owns, and when its frontend ends by itself that page hears `devtools-closed` `{devtools: <this wc>}`.
    inspects: Option<u64>,
    closing: tokio::sync::Mutex<()>,
    surface_change: view::SurfaceChange,
    document: Mutex<Document>,
    /// Taken before `document` and before the registry, never after either: a navigation's submission and its
    /// load number move together, and a failure's admission holds it through the UI's publication.
    loads: Mutex<navigation::Loads>,
    publisher: Mutex<Option<native::FramePublisher>>,
    submitting: Mutex<SurfaceUpdate>,
    surface_acks: Mutex<HashSet<(u64, i64)>>,
    surface_ack_tasks: Mutex<Vec<oneshot::Receiver<Result<(), String>>>>,
    surface_ack_errors: Mutex<Vec<String>>,
    ax_snapshot: Mutex<Option<Arc<native::AxSnapshot>>>,
    refresh_flags: AtomicU8,
    refresh_queued: AtomicBool,
}
impl Entry {
    fn is_root_frame(&self, session: &str, frame: &str) -> bool {
        self.page.session_id == session
            && self
                .document
                .lock()
                .expect("Preview document")
                .frame
                .as_deref()
                == Some(frame)
    }
}
#[derive(Clone)]
struct Route {
    wc: u64,
    debugger: Option<String>,
    relay: Option<Relay>,
    iframe: bool,
}
#[derive(Clone)]
struct Relay {
    attachment: u64,
    local_binding: Option<String>,
}
#[derive(Default)]
struct Pages {
    entries: Mutex<HashMap<u64, Arc<Entry>>>,
    routes: Mutex<HashMap<String, Route>>,
    dialogs: dialogs::Dialogs,
    streams: stream::Streams,
}
impl Pages {
    fn entry(&self, wc: u64) -> Result<Arc<Entry>, WireError> {
        self.entries
            .lock()
            .expect("Preview pages")
            .get(&wc)
            .cloned()
            .ok_or_else(|| WireError::new("gone", "Preview page ended"))
    }
    fn current(&self, wc: u64) -> Result<Identity, WireError> {
        runtime()
            .registry
            .lock()
            .expect("registry")
            .page(wc)
            .filter(|page| page.state == crate::registry::PageState::Live && page.kind != Kind::App)
            .map(|page| page.identity)
            .ok_or_else(|| WireError::new("gone", "Preview identity ended"))
    }
}
struct NavigationGate(Arc<Pages>);
#[cfg(feature = "test-automation")]
fn log_gate(wc: Option<u64>, request: &str, phase: &'static str) {
    crate::log::log(
        "preview.navigation.gate",
        json!({
            "wcId":wc,"request":format!("{:016x}", contexts::fingerprint(request)),"phase":phase
        }),
    );
}

impl NavigationHandler for NavigationGate {
    fn allow(&self, navigation: Navigation) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let pages = Arc::clone(&self.0);
        Box::pin(async move {
            let route = pages
                .routes
                .lock()
                .expect("Preview routes")
                .get(&navigation.session_id)
                .cloned();
            let Some(route) = route else {
                return false;
            };
            let Ok(identity) = pages.current(route.wc) else {
                return false;
            };
            let Ok(entry) = pages.entry(route.wc) else {
                return false;
            };
            // Fetch policy and the page observer consume independent queues. Bind the
            // decision to this pause in page order, after its own loading notifications.
            let root = entry.is_root_frame(&navigation.session_id, &navigation.frame_id);
            let mut gate = root.then(|| entry.loads.lock().expect("Preview loads").gate());
            if let Some(gate) = &mut gate {
                #[cfg(feature = "test-automation")]
                log_gate(Some(route.wc), &navigation.request_id, "waiting");
                let observed = gate.wait(&navigation.request_id).await.is_some();
                #[cfg(feature = "test-automation")]
                log_gate(
                    Some(route.wc),
                    &navigation.request_id,
                    if observed { "released" } else { "revoked" },
                );
                if !observed {
                    return false;
                }
            }
            let current = || {
                let Some(gate) = &gate else {
                    return original(identity).is_ok();
                };
                let _loads = entry.loads.lock().expect("Preview loads");
                gate.current(&navigation.request_id)
                    .is_some_and(|paused| original(paused).is_ok())
            };
            let url = match runtime()
                .gateway
                .original_url(&entry.partition, &navigation.url)
                .await
            {
                Ok(Some(url)) => url,
                Ok(None) => navigation.url.clone(),
                Err(_) => return false,
            };
            if !current() {
                return false;
            }
            let (main, watched) = {
                let document = entry.document.lock().expect("Preview document");
                (
                    document.frame.as_deref() == Some(&navigation.frame_id),
                    ["will-frame-navigate", "will-navigate"]
                        .into_iter()
                        .filter(|name| document.watches.contains(*name))
                        .collect::<Vec<_>>(),
                )
            };
            for kind in watched {
                if kind == "will-navigate" && !main {
                    continue;
                }
                let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
                let destination =
                    if entry.panel == Some(routing::Panel::Web) && kind == "will-frame-navigate" {
                        routing::web_destination(&url).await
                    } else {
                        None
                    };
                let (send, receive) = oneshot::channel();
                native_sink::request(
                    "wc.navigate",
                    json!({"wcId":route.wc,"kind":kind,"url":url,"panel":entry.panel,
                    "destination":destination,"isMainFrame":main,"isSameDocument":false,"isRedirect":kind=="will-redirect"}),
                    None,
                    move |answer| {
                        let _ = send.send(answer);
                    },
                );
                if !matches!(tokio::time::timeout_at(deadline, receive).await,
                    Ok(Ok(Ok(answer))) if answer["prevent"].as_bool() == Some(false))
                    || !current()
                {
                    return false;
                }
            }
            true
        })
    }

    #[cfg(feature = "test-automation")]
    fn navigation_expired(&self, session: &str, request: &str) {
        let wc = self
            .0
            .routes
            .lock()
            .expect("Preview routes")
            .get(session)
            .map(|route| route.wc);
        log_gate(wc, request, "expired");
    }

    /// A server's sign-in challenge to the page: main shows the person a credentials form (Electron's `login`); its
    /// answer is used for this one challenge and never kept here.
    fn authenticate(
        &self,
        challenge: AuthChallenge,
    ) -> Pin<Box<dyn Future<Output = Option<Credentials>> + Send>> {
        let pages = Arc::clone(&self.0);
        Box::pin(async move {
            let route = pages
                .routes
                .lock()
                .expect("Preview routes")
                .get(&challenge.session_id)
                .cloned()?;
            pages.current(route.wc).ok()?;
            let entry = pages.entry(route.wc).ok()?;
            let (send, receive) = oneshot::channel();
            native_sink::request(
                "wc.login",
                json!({"wcId":route.wc,"panel":entry.panel,"url":challenge.url,"origin":challenge.origin,
                    "scheme":challenge.scheme,"realm":challenge.realm}),
                None,
                move |answer| {
                    let _ = send.send(answer);
                },
            );
            let answer = receive.await.ok()?.ok()?;
            Some(Credentials {
                username: answer.get("username")?.as_str()?.to_owned(),
                password: answer.get("password")?.as_str()?.to_owned(),
            })
        })
    }
}

const TEXT: u8 = 1;
const AX: u8 = 2;
enum NativeTask {
    Input {
        key: native::SurfaceKey,
        input: native::Input,
        geometry: Option<native::FrameGeometry>,
        focus: Option<Arc<frame_scope::FocusedTarget>>,
    },
    Accessibility {
        key: native::SurfaceKey,
        generation: u64,
        target: native::AxTarget,
        action: native::AxAction,
    },
    Refresh {
        key: native::SurfaceKey,
    },
    Failure {
        key: native::SurfaceKey,
        message: String,
    },
}
enum Message {
    Call(Queued),
    Native(NativeTask),
    CloseParent {
        win: u64,
        done: oneshot::Sender<Result<(), WireError>>,
    },
    /// A `previewProfile.*` call: on this queue, so no page of a profile is made while it is deleted.
    Profile(profiles::ProfileCall),
    /// A persistent profile's page closed: its browser ends when no page of it is left (checked on this queue, so a
    /// page being made for it is never cut off).
    ProfileIdle(String),
}
struct Queued {
    call: Call,
    cancelled: oneshot::Receiver<()>,
    identity: Option<Identity>,
    script: Option<ScriptDocument>,
}
struct PendingEvaluation(Option<Call>);
impl Drop for PendingEvaluation {
    fn drop(&mut self) {
        if let Some(call) = self.0.take() {
            call.err("cancelled", "Preview evaluation ended before its reply");
        }
    }
}

struct ScriptDocument {
    wc: u64,
    entry: Arc<Entry>,
    context: Arc<str>,
}
impl ScriptDocument {
    fn capture(pages: &Pages, call: &Call) -> Option<Self> {
        if call.method != "wc.op" || call.params["op"].as_str() != Some("executeJavaScript") {
            return None;
        }
        let wc = call.params["wcId"].as_u64()?;
        let entry = pages.entry(wc).ok()?;
        let context = entry
            .document
            .lock()
            .expect("Preview document")
            .main_world
            .capture()?;
        Some(Self { wc, entry, context })
    }
    fn valid(&self, pages: &Pages) -> Result<(), WireError> {
        pages.current(self.wc)?;
        let entry = pages.entry(self.wc)?;
        if Arc::ptr_eq(&self.entry, &entry)
            && entry
                .document
                .lock()
                .expect("Preview document")
                .main_world
                .owns(&self.context)
        {
            Ok(())
        } else {
            Err(WireError::new(
                "gone",
                "original Preview execution context ended",
            ))
        }
    }
}

fn awaits_cdp_script(params: &Value) -> bool {
    params["method"].as_str() == Some("Runtime.awaitPromise")
        || (matches!(
            params["method"].as_str(),
            Some("Runtime.evaluate" | "Runtime.callFunctionOn" | "Runtime.runScript")
        ) && params
            .pointer("/params/awaitPromise")
            .and_then(Value::as_bool)
            == Some(true))
}
pub struct Service {
    send: mpsc::UnboundedSender<Message>,
    pages: Arc<Pages>,
    profile_root: std::path::PathBuf,
    stop: Mutex<Option<oneshot::Sender<()>>>,
    joined: Mutex<Option<oneshot::Receiver<Result<(), String>>>>,
}
#[cfg(feature = "test-automation")]
pub(crate) fn test_partition(wc: u64) -> Option<String> {
    runtime()
        .preview
        .pages
        .entry(wc)
        .ok()
        .map(|e| e.partition.clone())
}
impl Service {
    pub fn new(profile_root: std::path::PathBuf) -> Self {
        let (send, receive) = mpsc::unbounded_channel();
        let (stop, stopped) = oneshot::channel();
        let (finished, joined) = oneshot::channel();
        let pages = Arc::new(Pages::default());
        let actor_pages = Arc::clone(&pages);
        let actor_root = profile_root.clone();
        tauri::async_runtime::spawn(async move {
            let result = serve(actor_root, actor_pages, receive, stopped).await;
            let _ = finished.send(result);
        });
        Self {
            send,
            pages,
            profile_root,
            stop: Mutex::new(Some(stop)),
            joined: Mutex::new(Some(joined)),
        }
    }
    pub fn submit(&self, mut call: Call) {
        if call.method == "wc.op"
            && let (Some(wc), Some(op @ ("loadURL" | "stop"))) =
                (call.params["wcId"].as_u64(), call.params["op"].as_str())
        {
            log_navigation("preview.navigation.queued", wc, op, None);
        }
        let cancelled = call.cancellation();
        let identity = request_identity(&call);
        let script = ScriptDocument::capture(&self.pages, &call);
        if let Err(error) = self.send.send(Message::Call(Queued {
            call,
            cancelled,
            identity,
            script,
        })) && let Message::Call(queued) = error.0
        {
            queued.call.err("gone", "Preview service stopped");
        }
    }
    /// Queues one `previewProfile.*` call, main's or the core's.
    fn profile(&self, call: profiles::ProfileCall) {
        if let Err(error) = self.send.send(Message::Profile(call))
            && let Message::Profile(call) = error.0
        {
            call.refuse("gone", "Preview service stopped");
        }
    }
    fn native(&self, task: NativeTask) -> Result<(), native::SurfaceError> {
        self.send
            .send(Message::Native(task))
            .map_err(|_| native::SurfaceError::Disposed)
    }
    pub async fn close_parent(&self, win: u64) -> Result<(), WireError> {
        let (done, receive) = oneshot::channel();
        self.send
            .send(Message::CloseParent { win, done })
            .map_err(|_| WireError::new("gone", "Preview service stopped"))?;
        receive
            .await
            .map_err(|_| WireError::new("gone", "Preview service stopped"))?
    }
    pub async fn shutdown(&self) -> Result<(), String> {
        if let Some(stop) = self.stop.lock().expect("Preview stop").take() {
            let _ = stop.send(());
        }
        let joined = self.joined.lock().expect("Preview join").take();
        if let Some(joined) = joined {
            joined
                .await
                .map_err(|_| "Preview service ended without exit receipt".to_owned())??;
        }
        Ok(())
    }
}
fn wire(error: shell_preview::Error) -> WireError {
    WireError::new(error.code, error.message)
}
fn original(identity: Identity) -> Result<(), WireError> {
    if runtime()
        .registry
        .lock()
        .expect("registry")
        .current(identity)
    {
        Ok(())
    } else {
        Err(WireError::new("gone", "original Preview document ended"))
    }
}
fn owns(pages: &Pages, wc: u64, entry: &Arc<Entry>) -> Result<(), WireError> {
    pages.current(wc)?;
    if Arc::ptr_eq(entry, &pages.entry(wc)?) {
        Ok(())
    } else {
        Err(WireError::new("gone", "original Preview owner ended"))
    }
}
async fn serve(
    profile_root: std::path::PathBuf,
    pages: Arc<Pages>,
    mut receive: mpsc::UnboundedReceiver<Message>,
    mut stopped: oneshot::Receiver<()>,
) -> Result<(), String> {
    let mut browser: Option<Arc<Browser>> = None;
    let mut observer = None;
    let mut failure = None;
    let mut evaluations = tokio::task::JoinSet::new();
    loop {
        let message = tokio::select! {
            _ = &mut stopped => break,
            finished = evaluations.join_next(), if !evaluations.is_empty() => {
                if let Some(Err(error)) = finished {
                    failure = Some(format!("Preview evaluation task: {error}"));
                    break;
                }
                continue;
            },
            call = receive.recv() => match call { Some(call) => call, None => break },
        };
        let Queued {
            call,
            mut cancelled,
            identity,
            script,
        } = match message {
            Message::Call(queued) => queued,
            Message::Native(task) => {
                native_task(&pages, task).await;
                continue;
            }
            Message::Profile(call) => {
                profiles::handle(&pages, call).await;
                continue;
            }
            Message::ProfileIdle(partition) => {
                profiles::end_if_idle(&pages, &partition).await;
                continue;
            }
            Message::CloseParent { win, done } => {
                let children = runtime().registry.lock().expect("registry").children(win);
                let order = teardown_order(&pages, children);
                let result = close_each(order, |wc| close(&pages, wc))
                    .await
                    .map_err(|message| WireError::new("cleanup", message));
                let _ = done.send(result);
                continue;
            }
        };
        if cancelled.try_recv().is_ok() {
            if matches!(call.method.as_str(), "view.create" | "win.create")
                && let Some(wc) = call.params["wcId"].as_u64()
            {
                crate::close_record(wc);
            }
            call.err("cancelled", "Preview request cancelled before execution");
            continue;
        }
        if browser.is_none() {
            let launched = async {
                let executable = crate::runtime_inputs::preview_binary()
                    .map_err(|message| WireError::new("browser-missing", message))?;
                Browser::launch_with_hooks(
                    LaunchConfig {
                        executable,
                        profile_root: profile_root.clone(),
                        command_timeout: LaunchConfig::COMMAND_TIMEOUT,
                    },
                    Arc::new(NavigationGate(Arc::clone(&pages))),
                    Arc::new(initialize::Initializer),
                )
                .await
                .map_err(wire)
            };
            let launched = launched.await;
            match launched {
                Ok(value) => {
                    let value = Arc::new(value);
                    browser = Some(Arc::clone(&value));
                    if let Err(error) = crate::sessions::preview::install(
                        Arc::clone(&value),
                        Arc::clone(&runtime().gateway),
                    ) {
                        call.err("failed", error.clone());
                        failure = Some(error);
                        break;
                    }
                    pages.dialogs.install(Arc::new(dialogs::Live::new(&pages)));
                    let events = value.subscribe();
                    observer = Some(tauri::async_runtime::spawn(observe(
                        Arc::clone(&pages),
                        events,
                        Arc::clone(&value),
                    )));
                    if let Err(error) = value
                        .command("Target.setDiscoverTargets", json!({"discover":true}), None)
                        .await
                    {
                        failure = Some(format!(
                            "target discovery: {}: {}",
                            error.code, error.message
                        ));
                        call.err(error.code, error.message);
                        break;
                    }
                }
                Err(error) => {
                    if matches!(call.method.as_str(), "view.create" | "win.create")
                        && let Some(wc) = call.params["wcId"].as_u64()
                    {
                        crate::close_record(wc);
                    }
                    call.err(&error.code, error.message);
                    continue;
                }
            }
        }
        if cancelled.try_recv().is_ok() {
            if matches!(call.method.as_str(), "view.create" | "win.create")
                && let Some(wc) = call.params["wcId"].as_u64()
            {
                crate::close_record(wc);
            }
            call.err("cancelled", "Preview request cancelled before execution");
            continue;
        }
        if call.method.starts_with("session.") {
            let app = runtime().app.clone();
            if let Err(error) = app.run_on_main_thread(move || {
                if let Some(call) = crate::sessions::dispatch_with_cancel(call, cancelled) {
                    call.unsupported();
                }
            }) {
                crate::log::log(
                    "preview.session.dispatch",
                    json!({"error":error.to_string()}),
                );
            }
            continue;
        }
        match execute(&pages, &call.method, &call.params, identity, script).await {
            Ok(Execution::Awaiting(evaluation)) => {
                let pages = Arc::clone(&pages);
                let mut request = PendingEvaluation(Some(call));
                evaluations.spawn(async move {
                    let result = tokio::select! {
                        biased;
                        _ = &mut cancelled => Err(WireError::new("cancelled", "Preview evaluation cancelled")),
                        result = evaluation.receive(&pages) => result,
                    };
                    answer_call(&pages, request.0.take().expect("owned evaluation"), result).await;
                });
            }
            Ok(Execution::Complete(answer)) => answer_call(&pages, call, Ok(answer)).await,
            Err(error) => answer_call(&pages, call, Err(error)).await,
        }
    }
    evaluations.abort_all();
    while evaluations.join_next().await.is_some() {}
    receive.close();
    while let Ok(message) = receive.try_recv() {
        let Queued { call, .. } = match message {
            Message::Call(queued) => queued,
            Message::CloseParent { done, .. } => {
                let _ = done.send(Err(WireError::new("gone", "Preview service is stopping")));
                continue;
            }
            Message::Profile(call) => {
                call.refuse("gone", "Preview service is stopping");
                continue;
            }
            Message::Native(_) | Message::ProfileIdle(_) => continue,
        };
        if matches!(call.method.as_str(), "view.create" | "win.create")
            && let Some(wc) = call.params["wcId"].as_u64()
        {
            crate::close_record(wc);
        }
        call.err("gone", "Preview service is stopping");
    }
    let contents: Vec<_> = pages
        .entries
        .lock()
        .expect("Preview pages")
        .keys()
        .copied()
        .collect();
    let order = teardown_order(&pages, contents);
    let pages_cleanup = close_each(order, |wc| close(&pages, wc));
    // Every page (each DevTools view first) closed above, of every browser; then the browsers end: the shared one and
    // each persistent profile's.
    let browser_cleanup = async {
        let shared = async {
            if let Some(browser) = browser {
                let status = browser
                    .shutdown()
                    .await
                    .map_err(|error| format!("browser: {error}"))?;
                if !status.success() {
                    return Err(format!("browser exited unsuccessfully: {status}"));
                }
            }
            Ok(())
        };
        cleanup::settle(shared, profiles::end_all()).await
    };
    let mut result = cleanup::settle(pages_cleanup, browser_cleanup).await;
    if let Some(failure) = failure {
        result = cleanup::settle(async { Err(failure) }, async { result }).await;
    }
    if let Some(observer) = observer {
        observer.abort();
        match observer.await {
            Ok(()) => {}
            Err(tauri::Error::JoinError(error)) if error.is_cancelled() => {}
            Err(error) => {
                result = cleanup::settle(async { result }, async {
                    Err(format!("observer: {error}"))
                })
                .await;
            }
        }
    }
    result
}

enum Answer {
    Json(Value),
    Binary(Value, Arc<Vec<u8>>, Arc<Page>, Option<i64>),
}

enum Execution {
    Complete(Answer),
    Awaiting(Evaluation),
}
enum EvaluationKind {
    JavaScript(ScriptDocument),
    Cdp(Arc<Entry>),
    /// The last command's reply is the evaluation's; `Vec` holds the earlier commands of the same input event.
    Input(
        Arc<Entry>,
        Option<&'static str>,
        Vec<shell_preview::CommandReply>,
    ),
    Navigate(Arc<Entry>),
    Load {
        entry: Arc<Entry>,
        load: u64,
        url: String,
    },
}
struct Evaluation {
    reply: shell_preview::CommandReply,
    identity: Identity,
    kind: EvaluationKind,
}
impl Evaluation {
    async fn receive(self, pages: &Pages) -> Result<Answer, WireError> {
        let mut answer = self.reply.receive().await.map_err(wire)?;
        if let EvaluationKind::Cdp(entry) | EvaluationKind::Navigate(entry) = &self.kind {
            unmap_urls(&entry.partition, &mut answer)
                .await
                .map_err(crate::failed)?;
        }
        let result = match self.kind {
            EvaluationKind::JavaScript(document) => {
                document.valid(pages)?;
                if let Some(error) = answer.get("exceptionDetails") {
                    return Err(WireError::new("failed", error.to_string()));
                }
                json!({"result":answer.pointer("/result/value").cloned().unwrap_or(Value::Null)})
            }
            EvaluationKind::Cdp(_) => {
                original(self.identity)?;
                json!({"result":answer})
            }
            EvaluationKind::Input(entry, release, earlier) => {
                let wc = self.identity.wc;
                for reply in earlier {
                    reply.receive().await.map_err(wire)?;
                }
                owns(pages, wc, &entry)?;
                if let Some(kind) = release {
                    wc_event(wc, "input-event", json!([{"type":kind}]));
                }
                json!({"result":answer})
            }
            EvaluationKind::Navigate(entry) => {
                owns(pages, self.identity.wc, &entry)?;
                json!({"result":answer})
            }
            EvaluationKind::Load { entry, load, url } => {
                let wc = self.identity.wc;
                owns(pages, wc, &entry)?;
                let Some(error) = answer["errorText"].as_str() else {
                    log_navigation("preview.navigation.reply", wc, "committed", None);
                    return Ok(Answer::Json(Value::Null));
                };
                let code = crate::netmap::error_code(error);
                log_navigation("preview.navigation.reply", wc, "failed", code);
                if let Some(code) = code {
                    let original = runtime().gateway.original_url(&entry.partition, &url).await;
                    let shown = match original {
                        Ok(Some(shown)) => Some(shown),
                        Ok(None) => Some(url),
                        Err(_) => None,
                    };
                    if let Some(shown) = shown {
                        owns(pages, wc, &entry)?;
                        load_failure(&entry, wc, code, error, &shown, "reply", Some(load));
                    }
                }
                return Err(WireError::new("navigation", error));
            }
        };
        Ok(Answer::Json(result))
    }
}

async fn answer_call(pages: &Pages, call: Call, result: Result<Answer, WireError>) {
    match result {
        Ok(Answer::Json(value)) => call.ok(value),
        Ok(Answer::Binary(value, bytes, page, ack)) => {
            call.ok_bin(value, &bytes);
            if let Some(ack) = ack
                && let Err(error) = page.ack_frame(ack).await
            {
                crate::log::log("preview.frame.ack", json!({"error":error.to_string()}));
            }
        }
        Err(mut error) => {
            if matches!(call.method.as_str(), "view.create" | "win.create")
                && let Some(wc) = call.params["wcId"].as_u64()
            {
                if pages.entry(wc).is_ok() {
                    if let Err(cleanup) = close(pages, wc).await {
                        error.message = format!("{}; cleanup: {}", error.message, cleanup.message);
                    }
                } else {
                    crate::close_record(wc);
                }
            }
            call.err(&error.code, error.message);
        }
    }
}
async fn execute(
    pages: &Arc<Pages>,
    method: &str,
    params: &Value,
    expected: Option<Identity>,
    script: Option<ScriptDocument>,
) -> Result<Execution, WireError> {
    if method == "view.create" || method == "win.create" {
        return create(pages, method, params)
            .await
            .map(Answer::Json)
            .map(Execution::Complete);
    }
    if method == "wc.op"
        && let Some(op) = params["op"].as_str().filter(|op| commands::is_edit(op))
        && let Some(app) = params["wcId"].as_u64()
        && surface::hosts_preview(app)
    {
        let app_identity =
            expected.ok_or_else(|| WireError::new("gone", "original app edit owner ended"))?;
        original(app_identity)?;
        let wc = surface::edit_owner(app)
            .ok_or_else(|| crate::unsupported(&format!("wc.op {op}: no focused Preview")))?;
        let entry = pages.entry(wc)?;
        let key = surface::key(wc)
            .map_err(|error| WireError::new("native-surface", error.to_string()))?;
        commands::edit(
            &entry.browser,
            &entry.page.session_id,
            &iframe_sessions(pages, wc),
            Some(key),
            op,
        )
        .await?;
        original(app_identity)?;
        return Ok(Execution::Complete(Answer::Json(json!({}))));
    }
    let wc = {
        let registry = runtime().registry.lock().expect("registry");
        if method == "view.op" {
            registry
                .by_view(crate::number(params, "viewId")?)
                .map(|page| page.identity.wc)
        } else if method == "win.op" {
            registry
                .by_window(crate::number(params, "winId")?)
                .map(|page| page.identity.wc)
        } else {
            params["wcId"].as_u64()
        }
    }
    .ok_or_else(|| WireError::new("gone", "unknown Preview owner"))?;
    let identity = pages.current(wc)?;
    let bound = document_bound(method, params);
    if bound {
        if method == "wc.op" && params["op"].as_str() == Some("executeJavaScript") {
            script
                .as_ref()
                .ok_or_else(|| WireError::new("gone", "original Preview execution context ended"))?
                .valid(pages)?;
        } else {
            original(
                expected.ok_or_else(|| {
                    WireError::new("gone", "original Preview request owner ended")
                })?,
            )?;
        }
    }
    let entry = pages.entry(wc)?;
    // Every command below goes to the browser this page lives in.
    let browser = &Arc::clone(&entry.browser);
    let result = match method {
        "view.op" => {
            return view::operation(pages, wc, params)
                .await
                .map(Answer::Json)
                .map(Execution::Complete);
        }
        "win.op" => {
            return offscreen_operation(pages, wc, params)
                .await
                .map(Answer::Json)
                .map(Execution::Complete);
        }
        "wc.cdp.attach" => {
            if entry
                .document
                .lock()
                .expect("Preview document")
                .debugger
                .is_some()
            {
                return Err(WireError::new("attached", "debugger already attached"));
            }
            let answer = browser
                .command(
                    "Target.attachToTarget",
                    json!({"targetId":entry.page.target_id,"flatten":true}),
                    None,
                )
                .await
                .map_err(wire)?;
            let session = crate::string(&answer, "sessionId")?.to_owned();
            // A debugger holds the page, not its document: a load that commits meanwhile (the agent's own
            // `about:blank` on a never-loaded page answers before its document changes) must not refuse it.
            owns(pages, wc, &entry)?;
            let relay = params["previewRelay"]
                .as_u64()
                .filter(|_| entry.panel == Some(routing::Panel::Web))
                .map(|attachment| Relay {
                    attachment,
                    local_binding: params["localRelay"].as_str().map(str::to_owned),
                });
            pages.routes.lock().expect("Preview routes").insert(
                session.clone(),
                Route {
                    wc,
                    debugger: Some(session.clone()),
                    relay,
                    iframe: false,
                },
            );
            entry.document.lock().expect("Preview document").debugger = Some(session);
            json!({})
        }
        "wc.cdp.detach" => {
            let session = entry
                .document
                .lock()
                .expect("Preview document")
                .debugger
                .take()
                .ok_or_else(|| WireError::new("not-attached", "debugger not attached"))?;
            pages
                .routes
                .lock()
                .expect("Preview routes")
                .retain(|_, route| route.wc != wc || route.debugger.as_deref() != Some(&session));
            browser
                .command(
                    "Target.detachFromTarget",
                    json!({"sessionId":session}),
                    None,
                )
                .await
                .map_err(wire)?;
            json!({})
        }
        "wc.input" => {
            let zoom = runtime()
                .registry
                .lock()
                .expect("registry")
                .page(wc)
                .map_or(1.0, |page| page.zoom);
            let native_scale = entry
                .document
                .lock()
                .expect("Preview document")
                .viewport
                .device_scale_factor;
            let mut replies = Vec::new();
            let mut release = None;
            for (method, mut command) in
                electron_input::commands(&params["event"], zoom, native_scale)?
            {
                release = match (method, command["type"].as_str()) {
                    ("Input.dispatchMouseEvent", Some("mouseReleased")) => Some("mouseUp"),
                    ("Input.dispatchKeyEvent", Some("keyUp")) => Some("keyUp"),
                    _ => None,
                };
                input_scale::scale_input(method, &mut command, entry.page.emulation_scale())?;
                replies.push(
                    browser
                        .submit_command(method, command, Some(&entry.page.session_id))
                        .map_err(wire)?,
                );
            }
            let reply = replies
                .pop()
                .ok_or_else(|| WireError::new("invalid", "input event made no command"))?;
            // Submissions stay in the FIFO; Chromium may hold these replies until its dialog is answered.
            return Ok(Execution::Awaiting(Evaluation {
                reply,
                identity,
                kind: EvaluationKind::Input(entry, release, replies),
            }));
        }
        "wc.cdp.send" => {
            let method = crate::string(params, "method")?;
            let session = if params["debugger"].as_bool() == Some(true) {
                let root = entry
                    .document
                    .lock()
                    .expect("Preview document")
                    .debugger
                    .clone()
                    .ok_or_else(|| WireError::new("not-attached", "debugger not attached"))?;
                let session = params["sessionId"].as_str().unwrap_or(&root).to_owned();
                let authorized = pages
                    .routes
                    .lock()
                    .expect("Preview routes")
                    .get(&session)
                    .is_some_and(|route| {
                        route.wc == wc && route.debugger.as_deref() == Some(&root)
                    });
                if !authorized {
                    return Err(WireError::new(
                        "denied",
                        "CDP session is not owned by this debugger",
                    ));
                }
                session
            } else {
                if params.get("sessionId").is_some() {
                    return Err(WireError::new(
                        "denied",
                        "nested CDP requires its debugger owner",
                    ));
                }
                entry.page.session_id.clone()
            };
            let mut command_params = params.get("params").cloned().unwrap_or_else(|| json!({}));
            if method == "Page.navigate" {
                let url = crate::string(&command_params, "url")?;
                if let Some(mapped) = runtime()
                    .gateway
                    .map_url(&entry.partition, url)
                    .await
                    .map_err(crate::failed)?
                {
                    command_params["url"] = json!(mapped);
                }
            }
            if method == "Page.navigate" {
                // Chromium answers a navigation only when it commits or fails. The submission keeps its place in the
                // FIFO and begins the page's next load; the wait does not, so Stop and later commands still run.
                let (root, debugger) = {
                    let document = entry.document.lock().expect("Preview document");
                    (document.frame.clone(), document.debugger.clone())
                };
                let replaces = (session == entry.page.session_id
                    || debugger.as_deref() == Some(session.as_str()))
                    && navigation::replaces_main_load(&command_params, root.as_deref());
                let reply = {
                    let mut loads = entry.loads.lock().expect("Preview loads");
                    let reply = browser
                        .submit_command_settled(method, command_params, Some(&session))
                        .map_err(wire)?;
                    if replaces {
                        loads.begin();
                    }
                    reply
                };
                return Ok(Execution::Awaiting(Evaluation {
                    reply,
                    identity,
                    kind: EvaluationKind::Navigate(entry),
                }));
            }
            if method.starts_with("Input.") {
                input_scale::scale_input(
                    method,
                    &mut command_params,
                    entry.page.emulation_scale(),
                )?;
            }
            let reply = browser
                .submit_command(method, command_params, Some(&session))
                .map_err(wire)?;
            // A crashed renderer can leave its reply pending until timeout. Restore needs the FIFO meanwhile.
            if method == "Page.crash" || awaits_cdp_script(params) {
                return Ok(Execution::Awaiting(Evaluation {
                    reply,
                    identity,
                    kind: EvaluationKind::Cdp(entry),
                }));
            }
            if method.starts_with("Input.") {
                let release = match (
                    method,
                    params.pointer("/params/type").and_then(Value::as_str),
                ) {
                    ("Input.dispatchMouseEvent", Some("mouseReleased")) => Some("mouseUp"),
                    ("Input.dispatchKeyEvent", Some("keyUp")) => Some("keyUp"),
                    _ => None,
                };
                // Submission stays in the FIFO; Chromium may hold this reply until its dialog is answered.
                return Ok(Execution::Awaiting(Evaluation {
                    reply,
                    identity,
                    kind: EvaluationKind::Input(entry, release, Vec::new()),
                }));
            }
            let mut answer = reply.receive().await.map_err(wire)?;
            unmap_urls(&entry.partition, &mut answer)
                .await
                .map_err(crate::failed)?;
            if bound {
                original(identity)?;
            } else {
                pages.current(wc)?;
                if !Arc::ptr_eq(&entry, &pages.entry(wc)?) {
                    return Err(WireError::new("gone", "original Preview owner ended"));
                }
            }
            return Ok(Execution::Complete(Answer::Json(json!({"result":answer}))));
        }
        "wc.frame" => {
            let frame = entry
                .document
                .lock()
                .expect("Preview document")
                .frame_pixels
                .clone()
                .ok_or_else(|| WireError::new("empty", "Preview has no painted frame"))?;
            let (bytes, width, height) = frame.encode(params)?;
            original(identity)?;
            let ack = {
                let _submitting = entry.submitting.lock().expect("native frame submission");
                let mut doc = entry.document.lock().expect("Preview document");
                if doc.frame_pixels.as_ref().is_some_and(|p| p.same(&frame)) {
                    doc.pending_ack.take()
                } else {
                    None
                }
            };
            return Ok(Execution::Complete(Answer::Binary(
                json!({"width":width,"height":height}),
                bytes,
                Arc::clone(&entry.page),
                ack,
            )));
        }
        "wc.op" => {
            let op = crate::string(params, "op")?;
            let args = &params["args"];
            if op == "loadURL" {
                entry
                    .document
                    .lock()
                    .expect("Preview document")
                    .last_failure = None;
                log_navigation("preview.navigation.start", wc, "loadURL", None);
            }
            if op == "stop" {
                log_navigation("preview.navigation.stop", wc, "stop", None);
            }
            match op {
                "close" => {
                    close(pages, wc).await?;
                    return Ok(Execution::Complete(Answer::Json(json!({}))));
                }
                "focus" if surface::key(wc).is_ok() => {
                    let key = surface::key(wc)
                        .map_err(|error| WireError::new("native-surface", error.to_string()))?;
                    surface::focus(key).await?;
                    json!({})
                }
                "loadURL" => {
                    let mut mapped = args.clone();
                    let url = crate::string(args, "url")?;
                    if let Some(url) = runtime()
                        .gateway
                        .map_url(&entry.partition, url)
                        .await
                        .map_err(crate::failed)?
                    {
                        mapped["url"] = json!(url);
                    }
                    // Chromium answers a navigation only when it commits or fails. The submission keeps its place in
                    // the FIFO; the wait does not, so Stop and the next load still run while this one is pending.
                    let (reply, load) = {
                        let mut loads = entry.loads.lock().expect("Preview loads");
                        let reply = commands::submit_load(&entry.page, &mapped)?;
                        (reply, loads.begin())
                    };
                    return Ok(Execution::Awaiting(Evaluation {
                        reply,
                        identity,
                        kind: EvaluationKind::Load {
                            entry,
                            load,
                            url: url.to_owned(),
                        },
                    }));
                }
                "watchEvents" => {
                    let names: Vec<String> =
                        serde_json::from_value(args["names"].clone()).map_err(crate::failed)?;
                    let mut document = entry.document.lock().expect("Preview document");
                    document.watches = names.into_iter().collect();
                    json!({})
                }
                "setZoomFactor" => {
                    let factor = args["factor"]
                        .as_f64()
                        .filter(|factor| factor.is_finite() && *factor > 0.0)
                        .ok_or_else(|| {
                            WireError::new("invalid", "zoom must be a positive finite number")
                        })?;
                    let viewport = entry.document.lock().expect("Preview document").viewport;
                    let offscreen = runtime()
                        .registry
                        .lock()
                        .expect("registry")
                        .page(wc)
                        .is_some_and(|page| page.kind == Kind::PreviewOffscreen);
                    let layout = layout_metrics(viewport, factor)?;
                    if offscreen {
                        entry
                            .page
                            .resize_framed(layout, frames::frame_pixels(viewport))
                            .await
                    } else {
                        entry
                            .surface_change
                            .call(
                                "Emulation.setDeviceMetricsOverride",
                                entry.page.resize(layout),
                            )
                            .await
                    }
                    .map_err(wire)?;
                    if let Some(page) = runtime().registry.lock().expect("registry").page_mut(wc) {
                        page.zoom = factor;
                    }
                    wc_state(wc);
                    json!({})
                }
                "setFrameRate" => {
                    let fps = args["fps"]
                        .as_u64()
                        .filter(|fps| (1..=240).contains(fps))
                        .ok_or_else(|| WireError::new("invalid", "invalid frame rate"))?
                        as u32;
                    entry.document.lock().expect("Preview document").fps = fps;
                    crate::native_sink::emit("wc.state", json!({"wcId":wc,"frameRate":fps}));
                    json!({})
                }
                "startPainting" | "stopPainting" | "invalidate" => {
                    set_painting(&entry, op != "stopPainting").await?;
                    if op == "invalidate" {
                        repaint(&entry, wc, identity).await?;
                    }
                    json!({})
                }
                "streamOpen" => {
                    let offscreen = runtime()
                        .registry
                        .lock()
                        .expect("registry")
                        .page(wc)
                        .is_some_and(|page| page.kind == Kind::PreviewOffscreen);
                    if !offscreen {
                        return Err(WireError::new(
                            "invalid",
                            "only a viewer's offscreen page is streamed",
                        ));
                    }
                    pages
                        .streams
                        .open(wc, Arc::new(stream::Live::new(wc)), args)?;
                    json!({})
                }
                "streamConfigure" | "streamVisible" | "streamRefresh" | "streamRelease" => {
                    pages.streams.control(wc, op, args)?;
                    json!({})
                }
                "executeJavaScript" => {
                    let document = script.ok_or_else(|| {
                        WireError::new("gone", "original Preview execution context ended")
                    })?;
                    let reply = entry.page.submit_command("Runtime.evaluate",json!({"expression":crate::string(args,"code")?,
                        "uniqueContextId":document.context.as_ref(),"returnByValue":true,"awaitPromise":true,"userGesture":args["userGesture"].as_bool().unwrap_or(false)})).map_err(wire)?;
                    return Ok(Execution::Awaiting(Evaluation {
                        reply,
                        identity,
                        kind: EvaluationKind::JavaScript(document),
                    }));
                }
                op if commands::is_edit(op) => {
                    let key = match surface::key(wc) {
                        Ok(key) => Some(key),
                        Err(_)
                            if runtime()
                                .registry
                                .lock()
                                .expect("registry")
                                .page(wc)
                                .is_some_and(|page| page.kind == Kind::PreviewOffscreen) =>
                        {
                            None
                        }
                        Err(error) => {
                            return Err(WireError::new("native-surface", error.to_string()));
                        }
                    };
                    commands::edit(
                        browser,
                        &entry.page.session_id,
                        &iframe_sessions(pages, wc),
                        key,
                        op,
                    )
                    .await?;
                    Value::Null
                }
                _ => commands::operation(&entry.page, op, args).await?,
            }
        }
        _ => return Err(crate::unsupported(method)),
    };
    if bound {
        original(identity)?;
    } else {
        pages.current(wc)?;
    }
    Ok(Execution::Complete(Answer::Json(result)))
}

async fn create(pages: &Arc<Pages>, method: &str, params: &Value) -> Result<Value, WireError> {
    let wc = crate::number(params, "wcId")?;
    let preferences = if method == "view.create" {
        &params["webPreferences"]
    } else {
        &params["options"]["webPreferences"]
    };
    let partition = crate::sessions::canonical(crate::string(preferences, "session")?);
    if partition == "app" {
        return Err(WireError::new(
            "denied",
            "Preview cannot use the privileged app partition",
        ));
    }
    if let Some(inspected) = preferences.get("inspect").filter(|value| !value.is_null()) {
        let inspected = inspected
            .as_u64()
            .ok_or_else(|| WireError::new("invalid", "inspect must be a Preview page id"))?;
        return create_devtools(pages, method, params, wc, partition, inspected).await;
    }
    async {
        let context = crate::sessions::preview::page_context(partition)
            .await
            .map_err(crate::failed)?;
        // A persistent profile's page lives in that profile's own browser, never the shared ephemeral one.
        let browser = &crate::sessions::preview::browser_for(partition)
            .await
            .map_err(crate::failed)?;
        let created = async {
            let viewport = requested_viewport(params).await?;
            let page = browser
                .create_page(&context, viewport)
                .await
                .map_err(wire)?;
            Ok::<_, WireError>((viewport, page))
        }
        .await;
        let (viewport, page) = match created {
            Ok(created) => created,
            Err(error) => {
                return Err(
                    match crate::sessions::preview::release_page_context(partition, &context).await
                    {
                        Ok(()) => error,
                        Err(release) => WireError::new(
                            &error.code,
                            format!("{}; context disposal: {release}", error.message),
                        ),
                    },
                );
            }
        };
        register(
            pages,
            browser,
            method,
            wc,
            partition,
            context,
            None,
            routing::Panel::from_preferences(preferences),
            viewport,
            page,
        )
        .await
    }
    .await
}
/// The size a created page starts at: an offscreen window's own, else Electron's 800×600 until the owner lays it out.
async fn requested_viewport(params: &Value) -> Result<Viewport, WireError> {
    let side = |pointer: &str, default: u32| {
        params
            .pointer(pointer)
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(default)
    };
    Ok(Viewport {
        width: side("/options/width", 800),
        height: side("/options/height", 600),
        device_scale_factor: native_scale(None).await?,
    })
}

/// A view that shows `inspected`'s DevTools (`webPreferences.inspect`): Chromium's own frontend for that one page, in
/// its context, docked where the owner lays the view out. A page has at most one, a DevTools page none.
async fn create_devtools(
    pages: &Arc<Pages>,
    method: &str,
    params: &Value,
    wc: u64,
    partition: &str,
    inspected: u64,
) -> Result<Value, WireError> {
    if method != "view.create" {
        return Err(WireError::new(
            "unsupported",
            "DevTools dock only in a view of the app window",
        ));
    }
    pages.current(inspected)?;
    let target = pages.entry(inspected)?;
    let existing = || {
        pages
            .entries
            .lock()
            .expect("Preview pages")
            .iter()
            .find(|(_, entry)| entry.inspects == Some(inspected))
            .map(|(wc, entry)| (*wc, Arc::clone(entry)))
    };
    // A frontend its owner is closing still holds the page's DevTools until Chromium dropped it: the new dock waits
    // for that close (`close` holds `closing` throughout) instead of being refused.
    if let Some((previous, entry)) = existing()
        && pages.current(previous).is_err()
    {
        drop(entry.closing.lock().await);
    }
    let already_open = existing().is_some();
    devtools_admissible(
        target.inspects.is_some(),
        &target.partition,
        partition,
        already_open,
    )?;
    let viewport = requested_viewport(params).await?;
    // The frontend lives in the inspected page's own browser (a persistent profile's DevTools see only its targets).
    let page = target
        .browser
        .open_devtools(&target.page, viewport)
        .await
        .map_err(wire)?;
    let context = shell_preview::Partition {
        context_id: target.context.context_id.clone(),
    };
    register(
        pages,
        &target.browser,
        method,
        wc,
        partition,
        context,
        Some(inspected),
        None,
        viewport,
        page,
    )
    .await
}

/// Whether a page may get a DevTools view in `partition`: never a DevTools page itself, only in the inspected page's
/// own partition, and only one at a time.
fn devtools_admissible(
    inspected_is_devtools: bool,
    inspected_partition: &str,
    partition: &str,
    already_open: bool,
) -> Result<(), WireError> {
    if inspected_is_devtools {
        return Err(WireError::new("denied", "DevTools cannot inspect DevTools"));
    }
    if inspected_partition != partition {
        return Err(WireError::new(
            "denied",
            "DevTools must use the inspected page's partition",
        ));
    }
    if already_open {
        return Err(WireError::new(
            "denied",
            "This page's DevTools are already open",
        ));
    }
    Ok(())
}

/// Makes a created page one of the Preview's: its Entry and route, the document's first state, and the owner's first
/// `wc.state`. A setup that fails closes the page again.
#[allow(clippy::too_many_arguments)]
async fn register(
    pages: &Arc<Pages>,
    browser: &Arc<Browser>,
    method: &str,
    wc: u64,
    partition: &str,
    context: shell_preview::Partition,
    inspects: Option<u64>,
    panel: Option<routing::Panel>,
    viewport: Viewport,
    page: Page,
) -> Result<Value, WireError> {
    let page = Arc::new(page);
    let entry = Arc::new(Entry {
        page: Arc::clone(&page),
        browser: Arc::clone(browser),
        partition: partition.to_owned(),
        panel,
        context,
        inspects,
        closing: tokio::sync::Mutex::new(()),
        surface_change: view::SurfaceChange::new(wc),
        loads: Mutex::new(navigation::Loads::default()),
        document: Mutex::new(Document {
            frame: None,
            loader: None,
            main_world: contexts::MainWorld::default(),
            refresh: None,
            title_revision: 0,
            watches: HashSet::new(),
            debugger: None,
            viewport,
            painting: false,
            fps: 60,
            frame_pixels: None,
            paint_after: None,
            native_geometry: None,
            last_paint: None,
            pending_ack: None,
            navigation: navigation::Pending::default(),
            last_failure: None,
            layout: (method == "view.create").then_some(ViewLayout {
                bounds: native::Rect::default(),
                visible: true,
            }),
            marked: None,
            selection: native::TextRange::default(),
            text_target: None,
            native_contexts: contexts::BindingContexts::default(),
        }),
        publisher: Mutex::new(None),
        submitting: Mutex::default(),
        surface_acks: Mutex::new(HashSet::new()),
        surface_ack_tasks: Mutex::new(Vec::new()),
        surface_ack_errors: Mutex::new(Vec::new()),
        ax_snapshot: Mutex::new(None),
        refresh_flags: AtomicU8::new(0),
        refresh_queued: AtomicBool::new(false),
    });
    pages.routes.lock().expect("Preview routes").insert(
        page.session_id.clone(),
        Route {
            wc,
            debugger: None,
            relay: None,
            iframe: false,
        },
    );
    pages
        .entries
        .lock()
        .expect("Preview pages")
        .insert(wc, Arc::clone(&entry));
    let setup = async {
        if method == "win.create" {
            page.resize_framed(
                layout_metrics(viewport, 1.0)?,
                frames::frame_pixels(viewport),
            )
            .await
            .map_err(wire)?;
        }
        let tree = page
            .command("Page.getFrameTree", json!({}))
            .await
            .map_err(wire)?;
        entry.document.lock().expect("Preview document").frame = tree
            .pointer("/frameTree/frame/id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        page.command("Page.setLifecycleEventsEnabled", json!({"enabled":true}))
            .await
            .map_err(wire)?;
        page.command("Runtime.disable", json!({}))
            .await
            .map_err(wire)?;
        page.command("Runtime.enable", json!({}))
            .await
            .map_err(wire)?;
        // Runtime.disable drops every binding the session added (V8RuntimeAgentImpl::disable), the observer's
        // too, so without this no title, text or layout notice of this page ever reached the owner (Windows run
        // 44072093832: `typeof __momoNativeState` was "undefined" in the observer's world).
        page.command(
            "Runtime.addBinding",
            json!({"name":initialize::BINDING,"executionContextName":initialize::WORLD}),
        )
        .await
        .map_err(wire)?;
        Ok::<(), WireError>(())
    }
    .await;
    if let Err(error) = setup {
        // The page and its per-page context are owned by the Entry; close disposes both and keeps
        // the Entry for a retry if Chromium does not answer.
        return Err(match close(pages, wc).await {
            Ok(()) => error,
            Err(cleanup) => WireError::new(
                &error.code,
                format!("{}; cleanup: {}", error.message, cleanup.message),
            ),
        });
    }
    crate::native_sink::emit(
        "wc.state",
        json!({"wcId":wc,"nativeScaleFactor":viewport.device_scale_factor}),
    );
    wc_state(wc);
    if method == "win.create" {
        offscreen_state(wc, viewport);
    }
    Ok(json!({}))
}
fn log_navigation(event: &str, wc: u64, cause: &str, code: Option<i32>) {
    let state = runtime()
        .registry
        .lock()
        .expect("registry")
        .page(wc)
        .map(|page| (page.identity.generation, page.loading));
    crate::log::log(
        event,
        json!({
            "wcId":wc,"cause":cause,"code":code,
            "generation":state.map(|(generation, _)| generation),
            "loading":state.map(|(_, loading)| loading),
        }),
    );
}
fn load_failure(
    entry: &Entry,
    wc: u64,
    code: i32,
    message: &str,
    url: &str,
    cause: &str,
    load: Option<u64>,
) {
    // Held from the admission through the UI's publication: no newer load begins between them, so an older load's
    // failure cannot reach the page after the load that replaced it.
    let loads = entry.loads.lock().expect("Preview loads");
    let page = runtime()
        .registry
        .lock()
        .expect("registry")
        .page(wc)
        .map(|page| (page.identity.generation, page.loading));
    let Some((generation, loading)) = page else {
        return;
    };
    let admission = {
        let mut document = entry.document.lock().expect("Preview document");
        navigation::admit(
            &loads,
            &mut document.last_failure,
            generation,
            loading,
            message,
            load,
        )
    };
    match admission {
        navigation::Admission::Report => {}
        navigation::Admission::Duplicate => {
            log_navigation("preview.navigation.deduplicated", wc, cause, Some(code));
            return;
        }
        navigation::Admission::Superseded => {
            log_navigation("preview.navigation.superseded", wc, cause, Some(code));
            return;
        }
    }
    log_navigation("preview.navigation.failure", wc, cause, Some(code));
    if let Some(page) = runtime().registry.lock().expect("registry").page_mut(wc) {
        page.loading = false;
    }
    wc_state(wc);
    wc_event(wc, "did-fail-load", json!([code, message, url, true]));
    // An aborted request is not a page error (for example, Stop after a document committed).
    finish_visit(entry, wc, code != -3);
    wc_event(wc, "did-stop-loading", json!([]));
}
/// The pages (by `wc`) whose entry `wanted` picks.
fn pages_of(pages: &Pages, wanted: impl Fn(&Entry) -> bool) -> Vec<u64> {
    pages
        .entries
        .lock()
        .expect("Preview pages")
        .iter()
        .filter(|(_, entry)| wanted(entry))
        .map(|(wc, _)| *wc)
        .collect()
}
/// The order pages closed together go in: every DevTools view before the pages, so no inspected page's close ends a
/// frontend still waiting its turn (whose end its page would hear as a spurious `devtools-closed`).
fn teardown_order(pages: &Pages, ids: Vec<u64>) -> Vec<u64> {
    let entries = pages.entries.lock().expect("Preview pages");
    devtools_first(
        ids.into_iter()
            .map(|wc| {
                (
                    wc,
                    entries
                        .get(&wc)
                        .is_some_and(|entry| entry.inspects.is_some()),
                )
            })
            .collect(),
    )
}
fn devtools_first(pages: Vec<(u64, bool)>) -> Vec<u64> {
    let (devtools, others): (Vec<_>, Vec<_>) =
        pages.into_iter().partition(|(_, devtools)| *devtools);
    devtools
        .into_iter()
        .chain(others)
        .map(|(wc, _)| wc)
        .collect()
}
/// Closes `order` one page after another and names every page whose close failed. A page already `gone` (a
/// DevTools view Chromium ended with its page, or one its own close took first) is closed, not a failed teardown.
async fn close_each<F, C>(order: Vec<u64>, mut close: F) -> Result<(), String>
where
    F: FnMut(u64) -> C,
    C: std::future::Future<Output = Result<(), WireError>>,
{
    let mut errors = Vec::new();
    for wc in order {
        match close(wc).await {
            Ok(()) => {}
            Err(error) if error.code == "gone" => {}
            Err(error) => errors.push(format!("page {wc}: {}", error.message)),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
async fn close(pages: &Pages, wc: u64) -> Result<(), WireError> {
    let entry = pages.entry(wc)?;
    let _surface_change = entry.surface_change.lock("close").await;
    let _closing = entry.closing.lock().await;
    pages.dialogs.end(wc);
    pages.streams.end(wc);
    let key = {
        let mut submitting = entry.submitting.lock().expect("native frame submission");
        if let Some(ack) = submitting.discard_frame() {
            schedule_frame_ack(&entry, ack);
        }
        submitting.pending = None;
        let mut registry = runtime().registry.lock().expect("registry");
        let key = registry.page(wc).and_then(|page| match page.kind {
            Kind::PreviewView { view, .. } => Some(native::SurfaceKey {
                view,
                wc,
                generation: page.identity.generation,
            }),
            _ => None,
        });
        registry.begin_close(wc);
        entry.publisher.lock().expect("native publisher").take();
        key
    };
    let native_cleanup = async {
        let mut errors = Vec::new();
        if let Some(key) = key
            && let Err(error) = entry
                .surface_change
                .call("dispose", surface::dispose(key))
                .await
        {
            errors.push(format!("surface: {}", error.message));
        }
        let retained = entry
            .document
            .lock()
            .expect("Preview document")
            .pending_ack
            .take();
        if let Some(ack) = retained
            && let Err(error) = entry.page.ack_frame(ack).await
        {
            errors.push(format!("retained frame: {error}"));
        }
        let acknowledgements = std::mem::take(
            &mut *entry
                .surface_ack_tasks
                .lock()
                .expect("native frame acknowledgement tasks"),
        );
        for acknowledgement in acknowledgements {
            match acknowledgement.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => errors.push(error),
                Err(error) => errors.push(format!("frame acknowledgement receipt: {error}")),
            }
        }
        errors.append(
            &mut *entry
                .surface_ack_errors
                .lock()
                .expect("native frame errors"),
        );
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    };
    let page_cleanup = async {
        // A DevTools frontend is closed only once Chromium dropped it: until then `Target.openDevTools` would hand the
        // closing one to the next dock of the same page.
        if entry.inspects.is_some() {
            entry.page.close_until_gone(DEVTOOLS_CLOSE_WAIT).await
        } else {
            entry.page.close().await
        }
        .map_err(|error| format!("target: {error}"))?;
        // A DevTools page lives in its inspected page's context and never owns it.
        if entry.inspects.is_none() {
            crate::sessions::preview::release_page_context(&entry.partition, &entry.context)
                .await
                .map_err(|error| format!("context: {error}"))?;
        }
        pages
            .routes
            .lock()
            .expect("Preview routes")
            .retain(|_, route| route.wc != wc);
        pages.entries.lock().expect("Preview pages").remove(&wc);
        crate::close_record(wc);
        // A persistent profile's browser runs only while a page of it is open.
        if shell_preview::profiles::profile_of(&entry.partition).is_some() {
            let _ = runtime()
                .preview
                .send
                .send(Message::ProfileIdle(entry.partition.clone()));
        }
        Ok(())
    };
    cleanup::settle(native_cleanup, page_cleanup)
        .await
        .map_err(|message| WireError::new("cleanup", message))
}
async fn offscreen_operation(pages: &Pages, wc: u64, params: &Value) -> Result<Value, WireError> {
    let entry = pages.entry(wc)?;
    let op = crate::string(params, "op")?;
    let args = &params["args"];
    match op {
        "close" | "destroy" => close(pages, wc).await?,
        "setSize" | "setContentSize" | "setBounds" => {
            let args = if op == "setBounds" {
                &args["bounds"]
            } else {
                args
            };
            let viewport = Viewport {
                width: crate::number(args, "width")?
                    .try_into()
                    .map_err(crate::failed)?,
                height: crate::number(args, "height")?
                    .try_into()
                    .map_err(crate::failed)?,
                device_scale_factor: entry
                    .document
                    .lock()
                    .expect("Preview document")
                    .viewport
                    .device_scale_factor,
            };
            let zoom = runtime()
                .registry
                .lock()
                .expect("registry")
                .page(wc)
                .map(|page| page.zoom)
                .ok_or_else(|| WireError::new("gone", "Preview window ended"))?;
            let layout = layout_metrics(viewport, zoom)?;
            // Reject paints of the old size from the moment Chromium may paint at the new one.
            let previous = std::mem::replace(
                &mut entry.document.lock().expect("Preview document").viewport,
                viewport,
            );
            if let Err(error) = entry
                .page
                .resize_framed(layout, frames::frame_pixels(viewport))
                .await
            {
                entry.document.lock().expect("Preview document").viewport = previous;
                return Err(wire(error));
            }
            crate::native_sink::emit(
                "wc.state",
                json!({"wcId":wc,"nativeScaleFactor":viewport.device_scale_factor}),
            );
            offscreen_state(wc, viewport);
            if let Some(win) = pages.current(wc)?.win {
                crate::win_event(win, "resize");
            }
        }
        _ => return Err(crate::unsupported(&format!("offscreen win.op {op}"))),
    }
    Ok(json!({}))
}
fn layout_metrics(viewport: Viewport, zoom: f64) -> Result<Viewport, WireError> {
    let width = (f64::from(viewport.width) / zoom).round();
    let height = (f64::from(viewport.height) / zoom).round();
    let scale = viewport.device_scale_factor * zoom;
    if !(1.0..=16384.0).contains(&width)
        || !(1.0..=16384.0).contains(&height)
        || !(0.25..=8.0).contains(&scale)
    {
        return Err(WireError::new(
            "invalid",
            "Preview zoom exceeds the real Chromium viewport limits",
        ));
    }
    Ok(Viewport {
        width: width as u32,
        height: height as u32,
        device_scale_factor: scale,
    })
}
/// The primary screen's device pixels per DIP (main's `screen.getPrimaryDisplay().scaleFactor`).
pub(crate) async fn primary_scale() -> Result<f64, WireError> {
    native_scale(None).await
}

async fn native_scale(win: Option<u64>) -> Result<f64, WireError> {
    let (send, receive) = oneshot::channel();
    runtime()
        .app
        .run_on_main_thread(move || {
            let result = (|| {
                if let Some(win) = win {
                    let wc = runtime()
                        .registry
                        .lock()
                        .expect("registry")
                        .by_window(win)
                        .map(|page| page.identity.wc)
                        .ok_or_else(|| WireError::new("gone", "parent window ended"))?;
                    return crate::window_for_wc(wc)?
                        .scale_factor()
                        .map_err(crate::failed);
                }
                let (displays, primary) = crate::system::displays();
                displays
                    .iter()
                    .find(|display| display["id"].as_i64() == Some(primary))
                    .and_then(|display| display["scaleFactor"].as_f64())
                    .filter(|scale| scale.is_finite() && *scale > 0.0)
                    .ok_or_else(|| {
                        WireError::new("failed", "native primary display scale unavailable")
                    })
            })();
            let _ = send.send(result);
        })
        .map_err(crate::failed)?;
    receive.await.map_err(crate::failed)?
}
fn offscreen_state(wc: u64, viewport: Viewport) {
    let win = runtime()
        .registry
        .lock()
        .expect("registry")
        .page(wc)
        .and_then(|page| page.identity.win);
    if let Some(win) = win {
        let bounds = json!({"x":0,"y":0,"width":viewport.width,"height":viewport.height});
        crate::native_sink::emit(
            "win.state",
            json!({"winId":win,"bounds":bounds,"normalBounds":bounds,"contentBounds":bounds,
            "visible":false,"focused":false,"minimized":false,"maximized":false,"fullscreen":false}),
        );
    }
}

fn schedule_frame_ack(entry: &Entry, ack: i64) {
    let (done, finished) = oneshot::channel();
    {
        let mut tasks = entry
            .surface_ack_tasks
            .lock()
            .expect("native frame acknowledgement tasks");
        tasks.retain_mut(|task| match task.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) => true,
            Ok(Ok(())) => false,
            Ok(Err(error)) => {
                entry
                    .surface_ack_errors
                    .lock()
                    .expect("native frame errors")
                    .push(error);
                false
            }
            Err(error) => {
                entry
                    .surface_ack_errors
                    .lock()
                    .expect("native frame errors")
                    .push(format!("frame acknowledgement receipt: {error}"));
                false
            }
        });
        tasks.push(finished);
    }
    let page = Arc::clone(&entry.page);
    tauri::async_runtime::spawn(async move {
        let result = page
            .ack_frame(ack)
            .await
            .map_err(|error| format!("frame: {error}"));
        if let Err(error) = &result {
            crate::log::log("preview.frame.ack", json!({"error":error}));
        }
        let _ = done.send(result);
    });
}
/// Caller holds the frame submission lock, including during close and invalidation.
fn submit_frame(entry: &Entry, frame: native::EncodedFrame) {
    let key = frame.key;
    let ack = frame.ack;
    let Some(publisher) = entry.publisher.lock().expect("native publisher").clone() else {
        schedule_frame_ack(entry, ack);
        return;
    };
    entry
        .surface_acks
        .lock()
        .expect("native frame acknowledgements")
        .insert((key.generation, ack));
    match publisher.submit(frame) {
        Ok(()) => {}
        Err(native::FrameSubmitError::Rejected(error)) => {
            let owned = entry
                .surface_acks
                .lock()
                .expect("native frame acknowledgements")
                .remove(&(key.generation, ack));
            if owned {
                schedule_frame_ack(entry, ack);
            }
            crate::log::log("preview.frame.rejected", json!({"error":error.to_string()}));
        }
        Err(native::FrameSubmitError::Accepted { errors }) => {
            for error in errors {
                crate::log::log(
                    "preview.frame.accepted_error",
                    json!({"error":error.to_string()}),
                );
            }
        }
    }
}
/// A fresh capture of the whole page as its held paint (`invalidate`): a still page sends no screencast frame.
async fn repaint(entry: &Arc<Entry>, wc: u64, identity: Identity) -> Result<(), WireError> {
    // A still page has no reason to send another screencast event.
    let after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(crate::failed)?
        .as_secs_f64();
    {
        let mut doc = entry.document.lock().expect("Preview document");
        doc.paint_after = Some(after);
        doc.frame_pixels = None;
        doc.last_paint = None;
    }
    let pixels = frames::Pixels::new(entry.page.capture(json!({})).await.map_err(wire)?)?;
    let (width, height) = pixels.size();
    let _submitting = entry.submitting.lock().expect("native frame submission");
    original(identity)?;
    let mut doc = entry.document.lock().expect("Preview document");
    if !frames::pictures_window(&pixels, doc.viewport) {
        return Err(WireError::new(
            "stale",
            "Preview capture did not match the current viewport",
        ));
    }
    let ack = doc.pending_ack.take();
    let scale = doc.viewport.device_scale_factor;
    doc.frame_pixels = Some(pixels);
    drop(doc);
    if let Some(ack) = ack {
        schedule_frame_ack(entry, ack);
    }
    paint_ready(wc, width, height, scale);
    Ok(())
}
/// The page holds a new paint: its viewer's stream takes it, else Node hears `wc.paint`.
fn paint_ready(wc: u64, width: u32, height: u32, scale: f64) {
    if runtime().preview.pages.streams.painted(wc) {
        return;
    }
    crate::native_sink::emit(
        "wc.paint",
        json!({"wcId":wc,"width":width,"height":height,"scale":scale}),
    );
}
async fn set_painting(entry: &Entry, on: bool) -> Result<(), WireError> {
    {
        let mut submitting = entry.submitting.lock().expect("native frame submission");
        let mut doc = entry.document.lock().expect("Preview document");
        if doc.painting == on {
            return Ok(());
        }
        // observe() may receive the first (and only) frame before startScreencast replies.
        doc.painting = on;
        doc.last_paint = None;
        if !on {
            doc.frame_pixels = None;
            if let Some(ack) = submitting.discard_frame() {
                schedule_frame_ack(entry, ack);
            }
        }
    }
    let result = if on {
        entry
            .surface_change
            .call(
                "Page.startScreencast",
                entry
                    .page
                    .start_screencast(json!({"format":"png","everyNthFrame":1})),
            )
            .await
    } else {
        ack_retained(entry).await;
        entry
            .surface_change
            .call("Page.stopScreencast", entry.page.stop_screencast())
            .await
    };
    if let Err(error) = result {
        entry.document.lock().expect("Preview document").painting = !on;
        return Err(wire(error));
    }
    Ok(())
}

async fn ack_retained(entry: &Entry) {
    let ack = entry
        .document
        .lock()
        .expect("Preview document")
        .pending_ack
        .take();
    if let Some(ack) = ack
        && let Err(error) = entry.page.ack_frame(ack).await
    {
        crate::log::log("preview.frame.ack", json!({"error":error.to_string()}));
    }
}
fn unmap_urls<'a>(
    partition: &'a str,
    value: &'a mut Value,
) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        match value {
            Value::Object(object) => {
                for (key, value) in object {
                    if matches!(
                        key.as_str(),
                        "url" | "documentURL" | "sourceURL" | "unreachableUrl" | "securityOrigin"
                    ) {
                        if let Some(url) = value
                            .as_str()
                            .filter(|url| url.contains(':') && *url != "://")
                            && let Some(original) =
                                runtime().gateway.original_url(partition, url).await?
                        {
                            *value = json!(original);
                        }
                    } else {
                        unmap_urls(partition, value).await?;
                    }
                }
            }
            Value::Array(values) => {
                for value in values {
                    unmap_urls(partition, value).await?;
                }
            }
            _ => {}
        }
        Ok(())
    })
}

/// Protected by the frame submission lock. While the UI is changing documents,
/// keep only the newest frame for the newest generation. A still page may never
/// send a second frame. Each displaced frame still needs exactly one ACK.
#[derive(Default)]
struct SurfaceUpdate {
    pending: Option<PendingSurface>,
}
struct PendingSurface {
    key: native::SurfaceKey,
    frame: Option<native::EncodedFrame>,
}

impl PendingSurface {
    /// Return the receipt to release now. A late frame cannot displace this
    /// document's frame or acquire its generation.
    fn retain(&mut self, frame: native::EncodedFrame) -> Option<i64> {
        if frame.key != self.key {
            return Some(frame.ack);
        }
        self.frame.replace(frame).map(|old| old.ack)
    }
}

impl SurfaceUpdate {
    /// The observer owns the jobs. One job per busy surface follows the most
    /// recent invalidation, without queuing UI calls for intervening documents.
    fn dispatch(
        &mut self,
        key: native::SurfaceKey,
        work: &mut tokio::task::JoinSet<()>,
        update: impl Future<Output = ()> + Send + 'static,
    ) -> Option<i64> {
        let next = PendingSurface { key, frame: None };
        if let Some(old) = self.pending.replace(next) {
            return old.frame.map(|frame| frame.ack);
        }
        work.spawn(update);
        None
    }

    fn finish(&mut self, key: native::SurfaceKey) -> Option<PendingSurface> {
        self.pending.take_if(|pending| pending.key == key)
    }

    fn discard_frame(&mut self) -> Option<i64> {
        self.pending.as_mut()?.frame.take().map(|frame| frame.ack)
    }
}

fn invalidate_document(
    entry: &Arc<Entry>,
    wc: u64,
    change: navigation::FrameChange,
    work: &mut tokio::task::JoinSet<()>,
) {
    let mut submitting = entry.submitting.lock().expect("native frame submission");
    {
        let mut loads = entry.loads.lock().expect("Preview loads");
        let mut registry = runtime().registry.lock().expect("registry");
        let Some(before) = registry.page(wc).map(|page| page.identity) else {
            return;
        };
        let Some(after) = registry.invalidate(wc) else {
            return;
        };
        loads.invalidate(change, before, after);
    }
    {
        let mut document = entry.document.lock().expect("Preview document");
        if change == navigation::FrameChange::Root {
            Refresh::cancel(&mut document.refresh);
        }
        document.frame_pixels = None;
        document.last_paint = None;
        document.native_geometry = None;
        document.marked = None;
        document.text_target = None;
        document.selection = native::TextRange::default();
    }
    *entry.ax_snapshot.lock().expect("native AX snapshot") = None;

    let Ok(key) = surface::key(wc) else { return };
    // Text and accessibility refreshes must not read the old surface's geometry
    // while the UI is catching up with the new document.
    entry.publisher.lock().expect("native publisher").take();
    // A layout operation can hold surface_change until Chromium resumes this
    // very navigation. Only the synchronous invalidation belongs in CDP order.
    let target = Arc::clone(entry);
    if let Some(ack) = submitting.dispatch(key, work, async move {
        loop {
            let _change = target.surface_change.lock("synchronize").await;
            if synchronize_pending(&target).await {
                break;
            }
        }
    }) {
        schedule_frame_ack(entry, ack);
    }
}

/// The caller owns surface_change. A newer invalidation during the UI call
/// leaves its key and first frame untouched for the next turn.
async fn synchronize_pending(entry: &Entry) -> bool {
    let Some(key) = entry
        .submitting
        .lock()
        .expect("native frame submission")
        .pending
        .as_ref()
        .map(|pending| pending.key)
    else {
        return true;
    };
    let result = entry
        .surface_change
        .call("synchronize", surface::synchronize(key))
        .await;
    let mut submitting = entry.submitting.lock().expect("native frame submission");
    let Some(PendingSurface { frame, .. }) = submitting.finish(key) else {
        return false;
    };
    match result {
        Ok(publisher) if surface::key(key.wc).ok() == Some(key) => {
            *entry.publisher.lock().expect("native publisher") = publisher;
            if let Some(frame) = frame {
                submit_frame(entry, frame);
            }
            request_refresh(entry, key, TEXT | AX);
        }
        result => {
            if let Some(frame) = frame {
                schedule_frame_ack(entry, frame.ack);
            }
            if let Err(error) = result {
                crate::log::log(
                    "preview.surface.synchronize",
                    json!({"wcId":key.wc,"code":error.code,"message":error.message}),
                );
            }
        }
    }
    true
}
/// Applies one browser's events to its pages. When its stream ends (the browser exited) only that browser's pages
/// close: a persistent profile's browser ending never takes an ephemeral page or another profile's.
async fn observe(
    pages: Arc<Pages>,
    mut receive: shell_preview::EventReceiver,
    browser: Arc<Browser>,
) {
    #[cfg(feature = "test-automation")]
    let mut handling = (String::new(), Instant::now());
    let mut refreshes = tokio::task::JoinSet::<Refresh>::new();
    let mut surfaces = tokio::task::JoinSet::new();
    loop {
        #[cfg(feature = "test-automation")]
        if handling.1.elapsed() >= Duration::from_millis(500) {
            crate::log::log(
                "preview.event.slow",
                json!({"method":handling.0,"elapsedMs":handling.1.elapsed().as_millis()}),
            );
        }
        let next = tokio::select! {
            result = surfaces.join_next(), if !surfaces.is_empty() => {
                if let Some(Err(error)) = result {
                    crate::log::log("preview.surface.task",json!({"panic":error.is_panic()}));
                }
                continue;
            }
            result = refreshes.join_next(), if !refreshes.is_empty() => {
                if let Some(Ok(refresh)) = result {
                    refresh.publish(&pages);
                }
                continue;
            }
            event = receive.recv() => event,
        };
        let mut event = match next {
            Ok(event) => event,
            Err(error) => {
                crate::log::log("preview.events.ended", json!({"error":error.to_string()}));
                let ids = pages_of(&pages, |entry| Arc::ptr_eq(&entry.browser, &browser));
                let _ = close_each(teardown_order(&pages, ids), |wc| close(&pages, wc)).await;
                return;
            }
        };
        #[cfg(feature = "test-automation")]
        {
            handling.1 = Instant::now();
            handling.0.clear();
            handling.0.push_str(&event.method);
        }
        if event.method == "Target.detachedFromTarget" {
            if let Some(session) = event.params["sessionId"].as_str() {
                let detached = pages.routes.lock().expect("Preview routes").remove(session);
                if let Some(route) = detached
                    && let Ok(entry) = pages.entry(route.wc)
                {
                    let primary = entry.page.session_id == session;
                    let root = route.debugger.as_deref() == Some(session);
                    // The frontend went away by itself (its own close button, or Chromium ending it with the
                    // inspected page): the inspected page hears it as Electron's `devtools-closed`.
                    // Not while the owner closes it: that end is the owner's own.
                    if primary
                        && let Some(inspected) = entry.inspects
                        && pages.current(route.wc).is_ok()
                    {
                        wc_event(inspected, "devtools-closed", json!([{"devtools":route.wc}]));
                    }
                    crate::log::log(
                        "preview.target.detached",
                        json!({
                            "wcId":route.wc,"sessionId":session,"event":event.method,
                            "primary":primary,"debuggerRoot":root,"iframe":route.iframe,
                            "reason":event.params.get("reason")
                        }),
                    );
                    if root {
                        entry.document.lock().expect("Preview document").debugger = None;
                        pages
                            .routes
                            .lock()
                            .expect("Preview routes")
                            .retain(|_, child| child.debugger.as_deref() != Some(session));
                        let mut detached = json!({"wcId":route.wc,"reason":"target closed"});
                        if let Some(relay) = route.relay {
                            detached["attachment"] = json!(relay.attachment);
                        }
                        crate::native_sink::emit("wc.cdp.detached", detached);
                    }
                    if route.iframe && route.debugger.is_none() {
                        entry
                            .document
                            .lock()
                            .expect("Preview document")
                            .native_contexts
                            .detached(session);
                        invalidate_document(
                            &entry,
                            route.wc,
                            navigation::FrameChange::Child,
                            &mut surfaces,
                        );
                    }
                    if primary {
                        let _ = close(&pages, route.wc).await;
                    }
                }
            }
            // A child detach is also a message on its parent's debugger session. Let it
            // retire the relay's announced session before processing the next CDP event.
            let from_debugger = event.session_id.as_ref().is_some_and(|parent| {
                pages
                    .routes
                    .lock()
                    .expect("Preview routes")
                    .get(parent)
                    .is_some_and(|route| route.debugger.is_some())
            });
            if !from_debugger {
                continue;
            }
        }
        let route = event
            .session_id
            .as_ref()
            .and_then(|session| {
                pages
                    .routes
                    .lock()
                    .expect("Preview routes")
                    .get(session)
                    .cloned()
            })
            .or_else(|| {
                let target = event
                    .params
                    .pointer("/targetInfo/targetId")
                    .or_else(|| event.params.get("targetId"))?
                    .as_str()?;
                pages
                    .entries
                    .lock()
                    .expect("Preview pages")
                    .iter()
                    .find_map(|(wc, entry)| {
                        (entry.page.target_id == target).then_some(Route {
                            wc: *wc,
                            debugger: None,
                            relay: None,
                            iframe: false,
                        })
                    })
            });
        if event.method == "Target.attachedToTarget"
            && let (Some(mut route), Some(session)) =
                (route.clone(), event.params["sessionId"].as_str())
            && event
                .params
                .pointer("/targetInfo/type")
                .and_then(Value::as_str)
                == Some("iframe")
        {
            route.iframe = true;
            pages
                .routes
                .lock()
                .expect("Preview routes")
                .insert(session.to_owned(), route);
        }
        let Some(route) = route else {
            continue;
        };
        let Ok(entry) = pages.entry(route.wc) else {
            continue;
        };
        let Ok(identity) = pages.current(route.wc) else {
            continue;
        };
        if let Some(change) = navigation::RootRequest::decode(&event.method, &event.params)
            && let (Some(session), Some(frame)) = (
                event.session_id.as_deref(),
                event.params["frameId"].as_str(),
            )
            && entry.is_root_frame(session, frame)
        {
            entry
                .loads
                .lock()
                .expect("Preview loads")
                .observe(change, identity);
        }
        if event.method != "Page.screencastFrame" {
            let mut params = event.params.as_ref().clone();
            if unmap_urls(&entry.partition, &mut params).await.is_err() {
                continue;
            }
            event.params = Arc::new(params);
        }
        if original(identity).is_err() {
            continue;
        }
        if route.debugger.is_some() {
            let root = route.debugger.as_deref();
            let nested = event
                .session_id
                .as_deref()
                .filter(|session| Some(*session) != root);
            let mut message =
                json!({"wcId":route.wc,"method":event.method,"params":event.params.as_ref()});
            if let Some(nested) = nested {
                message["sessionId"] = json!(nested);
            }
            if let Some(relay) = route.relay {
                if let Some(binding) = relay.local_binding {
                    message["binding"] = json!(binding);
                    message["persistentProfile"] =
                        json!(shell_preview::profiles::profile_of(&entry.partition).is_some());
                } else {
                    if !event.method.starts_with("Target.") {
                        let frame =
                            routing::relay_frame(route.wc, &entry.partition, &mut message).await;
                        message = json!({"wcId":route.wc,"relayFrame":frame});
                    }
                    // Both a prepared frame and a change to the paired checkpoint belong to this attachment.
                    message["attachment"] = json!(relay.attachment);
                }
            }
            crate::native_sink::emit("wc.cdp.message", message);
            continue;
        }
        if event.method == "Target.targetCrashed" {
            if let Some(update) = events::decode(&event) {
                update_page(&entry, route.wc, update).await;
            }
            continue;
        }
        let Some(session) = event.session_id.as_deref() else {
            continue;
        };
        if session != entry.page.session_id && !route.iframe {
            continue;
        }
        if event.method == "Page.downloadWillBegin" {
            // Chromium has refused it already (`Browser.setDownloadBehavior` deny); the page's own session names it,
            // as Electron's `will-download` named the page, so the panel can offer the address to the system browser.
            let destination = if entry.panel == Some(routing::Panel::Web) {
                routing::web_destination(event.params["url"].as_str().unwrap_or_default()).await
            } else {
                None
            };
            crate::native_sink::emit(
                "session.download",
                json!({"partition":entry.partition,"wcId":route.wc,"panel":entry.panel,"url":event.params["url"],
                    "destination":destination,"filename":event.params["suggestedFilename"],"mimeType":"","totalBytes":-1}),
            );
            continue;
        }
        match dialogs::decode(&event) {
            Some(dialogs::Event::Opening(opening)) => {
                tauri::async_runtime::spawn(pages.dialogs.opened(route.wc, session, &opening));
                continue;
            }
            Some(dialogs::Event::Closed) => {
                pages.dialogs.closed(route.wc, session);
                continue;
            }
            None => {}
        }
        let update = if route.iframe {
            None
        } else {
            events::decode(&event)
        };
        let change = navigation::FrameChange::decode(
            &event.method,
            &event.params,
            session == entry.page.session_id,
            entry
                .document
                .lock()
                .expect("Preview document")
                .frame
                .as_deref(),
        );
        if let Some(change) = change {
            invalidate_document(&entry, route.wc, change, &mut surfaces);
        }
        entry
            .document
            .lock()
            .expect("Preview document")
            .native_contexts
            .observe(&event);
        if event.method == "Runtime.bindingCalled" {
            let notification = {
                let document = entry.document.lock().expect("Preview document");
                document.native_contexts.notification(
                    &event,
                    &entry.page.session_id,
                    document.frame.as_deref(),
                )
            };
            match notification {
                Some(contexts::Notification::Text) => {
                    if let Ok(key) = surface::key(route.wc) {
                        request_refresh(&entry, key, TEXT);
                    }
                }
                Some(contexts::Notification::Layout) => {
                    if let Ok(key) = surface::key(route.wc) {
                        request_refresh(&entry, key, TEXT | AX);
                    }
                }
                Some(contexts::Notification::Title(title)) => {
                    entry
                        .document
                        .lock()
                        .expect("Preview document")
                        .title_revision += 1;
                    let changed = {
                        let mut registry = runtime().registry.lock().expect("registry");
                        let current = registry.current(identity);
                        let changed = current
                            && registry.page_mut(route.wc).is_some_and(|page| {
                                if page.title == title {
                                    return false;
                                }
                                page.title.clone_from(&title);
                                true
                            });
                        #[cfg(feature = "test-automation")]
                        crate::log::log(
                            "preview.title.publish",
                            json!({
                                "wcId":route.wc,"identityCurrent":current,"changed":changed,
                                "hash":format!("{:016x}", contexts::fingerprint(&title))
                            }),
                        );
                        changed
                    };
                    if changed {
                        wc_state(route.wc);
                        wc_event(route.wc, "page-title-updated", json!([title, true]));
                    }
                }
                _ => {}
            }
            continue;
        }
        if route.iframe {
            continue;
        }
        if event.method == "Page.screencastFrame" {
            let ack = event.params["sessionId"].as_i64();
            let deliver = {
                let document = entry.document.lock().expect("Preview document");
                document.painting
                    && document.last_paint.is_none_or(|last| {
                        last.elapsed() >= Duration::from_secs_f64(1.0 / f64::from(document.fps))
                    })
            };
            if deliver {
                ack_retained(&entry).await;
                if original(identity).is_err() {
                    if let Some(ack) = ack {
                        let _submitting = entry.submitting.lock().expect("native frame submission");
                        if pages.current(route.wc).is_ok() {
                            schedule_frame_ack(&entry, ack);
                        }
                    }
                    continue;
                }
                match frames::Frame::from_event(Arc::clone(&event.params)) {
                    Ok(frame) => {
                        let (width, height, scale) = (frame.width(), frame.height(), frame.scale());
                        {
                            let mut submitting =
                                entry.submitting.lock().expect("native frame submission");
                            if original(identity).is_err() {
                                if pages.current(route.wc).is_ok() {
                                    schedule_frame_ack(&entry, frame.ack());
                                }
                                continue;
                            }
                            let offscreen = runtime()
                                .registry
                                .lock()
                                .expect("registry")
                                .page(route.wc)
                                .is_some_and(|page| page.kind == Kind::PreviewOffscreen);
                            {
                                let mut document = entry.document.lock().expect("Preview document");
                                if offscreen
                                    && !frames::pictures_window(&frame.pixels, document.viewport)
                                {
                                    drop(document);
                                    crate::log::log(
                                        "preview.frame.stale",
                                        json!({"wcId":route.wc,"width":width,"height":height}),
                                    );
                                    schedule_frame_ack(&entry, frame.ack());
                                    continue;
                                }
                                if !document.painting
                                    || document.paint_after.is_some_and(|after| {
                                        event.params["metadata"]["timestamp"]
                                            .as_f64()
                                            .is_none_or(|time| time < after)
                                    })
                                {
                                    drop(document);
                                    schedule_frame_ack(&entry, frame.ack());
                                    continue;
                                }
                                document.frame_pixels = Some(frame.pixels.clone());
                                document.pending_ack = offscreen.then_some(frame.ack());
                                document.last_paint = Some(Instant::now());
                            }
                            if let Ok(key) = surface::key(route.wc) {
                                let frame = frame.native(key);
                                if let Some(pending) = &mut submitting.pending {
                                    if let Some(ack) = pending.retain(frame) {
                                        schedule_frame_ack(&entry, ack);
                                    }
                                } else {
                                    submit_frame(&entry, frame);
                                }
                            } else if !offscreen {
                                schedule_frame_ack(&entry, frame.ack());
                            }
                        }
                        paint_ready(route.wc, width, height, scale);
                        continue;
                    }
                    Err(error) => {
                        crate::log::log("preview.frame.invalid", json!({"message":error.message}))
                    }
                }
            }
            if let Some(ack) = ack {
                let _submitting = entry.submitting.lock().expect("native frame submission");
                if pages.current(route.wc).is_ok() {
                    schedule_frame_ack(&entry, ack);
                }
            }
            continue;
        }
        let failure = {
            let mut document = entry.document.lock().expect("Preview document");
            let frame = document.frame.clone();
            document
                .navigation
                .observe(&event.method, &event.params, frame.as_deref())
        };
        if let Some(failure) = failure {
            if let Some(code) = crate::netmap::error_code(&failure.error) {
                load_failure(
                    &entry,
                    route.wc,
                    code,
                    &failure.error,
                    &failure.url,
                    "event",
                    None,
                );
            } else {
                crate::log::log(
                    "preview.navigation.unknown-error",
                    json!({"wcId":route.wc,"error":failure.error}),
                );
            }
            continue;
        }
        {
            let mut document = entry.document.lock().expect("Preview document");
            let Document {
                main_world, frame, ..
            } = &mut *document;
            main_world.observe(&event, frame.as_deref());
        }
        if event.method == "Page.lifecycleEvent" {
            lifecycle(&entry, route.wc, &event.params, &mut refreshes);
        }
        if event.method == "Page.frameNavigated"
            && event.params.pointer("/frame/parentId").is_none()
        {
            ack_retained(&entry).await;
            entry.document.lock().expect("Preview document").loader = event
                .params
                .pointer("/frame/loaderId")
                .and_then(Value::as_str)
                .map(str::to_owned);
        }
        if let Some(update) = update {
            update_page(&entry, route.wc, update).await;
        }
        if matches!(
            event.method.as_str(),
            "Page.frameNavigated" | "Page.navigatedWithinDocument"
        ) {
            refresh_state(&entry, route.wc, &mut refreshes);
        }
    }
}
fn update_location(
    page: &mut crate::registry::Page,
    url: &str,
    same_document: bool,
    restored: bool,
) {
    page.url = url.to_owned();
    if !same_document {
        // Untitled documents send no initial title binding. Stop can precede
        // the async title read, and an empty visit keeps this URL's saved title.
        page.title.clear();
        if !restored {
            page.loading = true;
        }
    }
}

async fn update_page(entry: &Entry, wc: u64, update: events::Update) {
    match update {
        events::Update::Navigation {
            frame_id,
            url,
            main_frame,
            same_document,
            restored,
        } => {
            let mut document = entry.document.lock().expect("Preview document");
            let main = main_frame.unwrap_or(document.frame.as_deref() == Some(&frame_id));
            if !main {
                return;
            }
            document.frame = Some(frame_id);
            if !same_document {
                document.frame_pixels = None;
                document.navigation.committed(entry.panel, &url);
            }
            if let Some(page) = runtime().registry.lock().expect("registry").page_mut(wc) {
                update_location(page, &url, same_document, restored);
            }
            drop(document);
            wc_state(wc);
            if same_document {
                wc_event(wc, "did-navigate-in-page", json!([url, true]));
            } else {
                crate::native_sink::emit("wc.state", json!({"wcId":wc,"crashed":false}));
                wc_event(wc, "did-navigate", json!([url]));
                if restored {
                    stop_loading(entry, wc);
                }
            }
        }
        events::Update::Loading { frame_id, loading } => {
            if frame_id.as_deref()
                != entry
                    .document
                    .lock()
                    .expect("Preview document")
                    .frame
                    .as_deref()
            {
                return;
            }
            if !loading {
                stop_loading(entry, wc);
                return;
            }
            if let Some(page) = runtime().registry.lock().expect("registry").page_mut(wc) {
                page.loading = true;
            }
            wc_state(wc);
            wc_event(wc, "did-start-loading", json!([]));
            log_navigation("preview.navigation.start", wc, "frameStartedLoading", None);
        }
        events::Update::Console {
            level,
            message,
            line,
            source,
        } => {
            if entry
                .document
                .lock()
                .expect("Preview document")
                .watches
                .contains("console-message")
            {
                let level = match level.as_str() {
                    "error" | "assert" => "error",
                    "warning" | "warn" => "warning",
                    "debug" => "debug",
                    _ => "info",
                };
                native_sink::emit(
                    "wc.event",
                    json!({"wcId":wc,"panel":entry.panel,"name":"console-message",
                        "args":[{"level":level,"message":message,"lineNumber":line,"sourceId":source}]}),
                );
            }
        }
        events::Update::Crashed { reason } => {
            Refresh::cancel(&mut entry.document.lock().expect("Preview document").refresh);
            if let Some(page) = runtime().registry.lock().expect("registry").page_mut(wc) {
                page.loading = false;
            }
            crate::native_sink::emit(
                "wc.state",
                json!({"wcId":wc,"loading":false,"crashed":true}),
            );
            wc_event(wc, "render-process-gone", json!([{"reason":reason}]));
        }
        events::Update::WindowOpen {
            url,
            frame_name,
            user_gesture,
        } => {
            let destination = if entry.panel.is_some() {
                routing::web_destination(&url).await
            } else {
                None
            };
            native_sink::request(
                "wc.windowOpen",
                json!({"wcId":wc,"url":url,"panel":entry.panel,"frameName":frame_name,"destination":destination,
                "disposition":if user_gesture{"foreground-tab"}else{"new-popup"},"features":""}),
                None,
                |_| {},
            );
        }
        events::Update::Detached { session_id } => {
            let mut document = entry.document.lock().expect("Preview document");
            if document.debugger.as_deref() == Some(&session_id) {
                document.debugger = None;
                crate::native_sink::emit(
                    "wc.cdp.detached",
                    json!({"wcId":wc,"reason":"target closed"}),
                );
            }
        }
    }
}
/// Record the committed address (before any in-page navigation) with the title at stop. Eligibility,
/// including credential and scheme filtering, belongs to the core's existing history store.
fn finish_visit(entry: &Entry, wc: u64, failed: bool) {
    // A failed load can stop on a different task. Snapshot URL and title
    // under the same document lock as the commit.
    let visit = {
        let mut doc = entry.document.lock().expect("Preview document");
        doc.navigation.stopped_visit(failed).and_then(|url| {
            runtime()
                .registry
                .lock()
                .expect("registry")
                .page(wc)
                .map(|page| (url, page.title.clone()))
        })
    };
    if let Some((url, title)) = visit {
        let _ = crate::core_ipc::call_method(
            "previewHistory.add",
            json!({"userData":runtime().user_data,"url":url,"title":title}),
        );
    }
}

fn stop_loading(entry: &Entry, wc: u64) {
    let changed = {
        let mut registry = runtime().registry.lock().expect("registry");
        registry.page_mut(wc).is_some_and(|page| {
            let was_loading = page.loading;
            page.loading = false;
            was_loading
        })
    };
    if changed {
        wc_state(wc);
        finish_visit(entry, wc, false);
        wc_event(wc, "did-stop-loading", json!([]));
    }
}

fn lifecycle(
    entry: &Entry,
    wc: u64,
    params: &Value,
    refreshes: &mut tokio::task::JoinSet<Refresh>,
) {
    let matching = {
        let mut document = entry.document.lock().expect("Preview document");
        if params["frameId"].as_str() != document.frame.as_deref() {
            return;
        }
        if params["name"].as_str() == Some("init") {
            document.loader = params["loaderId"].as_str().map(str::to_owned);
        }
        params["loaderId"].as_str() == document.loader.as_deref()
    };
    if !matching {
        return;
    }
    match params["name"].as_str() {
        Some("DOMContentLoaded") => wc_event(wc, "dom-ready", json!([])),
        Some("load") => {
            refresh_state(entry, wc, refreshes);
            stop_loading(entry, wc);
            wc_event(wc, "did-finish-load", json!([]));
            if let Some(win) = runtime()
                .registry
                .lock()
                .expect("registry")
                .page(wc)
                .and_then(|page| page.identity.win)
            {
                crate::win_event(win, "ready-to-show");
            }
        }
        _ => {}
    }
}
// A renderer can hold Runtime.evaluate until a redirect's Fetch pause is released.
// The observer must keep draining that same stream while the replies are pending.
struct Refresh {
    identity: Identity,
    task: tokio::task::Id,
    history: Option<(bool, bool)>,
    title: Option<String>,
    revision: u64,
    context: Option<Arc<str>>,
}

fn refresh_state(entry: &Entry, wc: u64, refreshes: &mut tokio::task::JoinSet<Refresh>) {
    let Some(identity) = runtime()
        .registry
        .lock()
        .expect("registry")
        .page(wc)
        .map(|p| p.identity)
    else {
        return;
    };
    let mut doc = entry.document.lock().expect("Preview document");
    Refresh::cancel(&mut doc.refresh);
    let handle = Refresh::start(
        refreshes,
        entry.page.clone(),
        identity,
        doc.main_world.id().zip(doc.main_world.capture()),
        doc.title_revision,
    );
    doc.refresh = Some(handle);
}

impl Refresh {
    fn start(
        refreshes: &mut tokio::task::JoinSet<Self>,
        page: Arc<Page>,
        identity: Identity,
        context: Option<(i64, Arc<str>)>,
        revision: u64,
    ) -> tokio::task::AbortHandle {
        refreshes.spawn(async move {
            let history = page
                .command("Page.getNavigationHistory", json!({}))
                .await
                .ok()
                .and_then(|history| {
                    let index = history["currentIndex"].as_u64()?;
                    let entries = history["entries"].as_array()?;
                    Some((index > 0, index + 1 < entries.len() as u64))
                });
            let title = if let Some((context, _)) = &context {
                page.command(
                    "Runtime.evaluate",
                    json!({"expression":"document.title","contextId":context,"returnByValue":true}),
                )
                .await
                .ok()
                .and_then(|answer| answer.pointer("/result/value")?.as_str().map(str::to_owned))
            } else {
                None
            };
            Self {
                identity,
                task: tokio::task::id(),
                history,
                title,
                revision,
                context: context.map(|(_, unique)| unique),
            }
        })
    }

    fn cancel(pending: &mut Option<tokio::task::AbortHandle>) {
        if let Some(task) = pending.take() {
            task.abort();
        }
    }

    fn take_current(&self, pending: &mut Option<tokio::task::AbortHandle>) -> bool {
        if pending
            .as_ref()
            .is_none_or(|handle| handle.id() != self.task)
        {
            return false;
        }
        *pending = None;
        true
    }

    fn apply(&mut self, registry: &mut crate::registry::Registry) -> bool {
        // The latest task belongs to the committed root until a root commit,
        // detach or crash cancels it. A child or a download start only changes
        // the surface generation. Keep history, but never publish a stale title.
        let Some(page) = registry.page_mut(self.identity.wc) else {
            return false;
        };
        if page.state != crate::registry::PageState::Live || page.identity.win != self.identity.win
        {
            return false;
        }
        if page.identity != self.identity {
            self.title = None;
        }
        if let Some(title) = &self.title {
            page.title.clone_from(title);
        }
        true
    }

    // Only the observer publishes, in order with document changes and title bindings.
    fn publish(mut self, pages: &Pages) {
        let wc = self.identity.wc;
        let Ok(entry) = pages.entry(wc) else { return };
        {
            let mut doc = entry.document.lock().expect("Preview document");
            if !self.take_current(&mut doc.refresh) {
                return;
            }
            if doc.title_revision != self.revision
                || !self
                    .context
                    .as_ref()
                    .is_some_and(|unique| doc.main_world.owns(unique))
            {
                self.title = None;
            }
        }
        if !self.apply(&mut runtime().registry.lock().expect("registry")) {
            return;
        }
        if let Some((back, forward)) = self.history {
            crate::native_sink::emit(
                "wc.state",
                json!({"wcId":wc,"canGoBack":back,"canGoForward":forward}),
            );
        }
        if let Some(title) = self.title {
            #[cfg(feature = "test-automation")]
            crate::log::log(
                "preview.title.refresh",
                json!({"wcId":wc,"hash":format!("{:016x}", contexts::fingerprint(&title))}),
            );
            wc_state(wc);
            wc_event(wc, "page-title-updated", json!([title, true]));
        }
    }
}

fn document_bound(method: &str, params: &Value) -> bool {
    match method {
        "wc.frame" | "wc.input" => true,
        "wc.op" => params["op"].as_str() == Some("executeJavaScript"),
        "wc.cdp.send" => !matches!(
            params["method"].as_str(),
            Some(
                "Page.navigate"
                    | "Page.reload"
                    | "Page.navigateToHistoryEntry"
                    | "Page.stopLoading"
            )
        ),
        _ => false,
    }
}
fn request_identity(call: &Call) -> Option<Identity> {
    let registry = runtime().registry.lock().expect("registry");
    let page = match call.method.as_str() {
        "view.op" => registry.by_view(call.params["viewId"].as_u64()?),
        "win.op" => registry.by_window(call.params["winId"].as_u64()?),
        _ => registry.page(call.params["wcId"].as_u64()?),
    }?;
    Some(page.identity)
}
pub fn dispatch(call: Call) -> Option<Call> {
    if stream::core_asks(&call.method) {
        stream::from_main(call);
        return None;
    }
    if tabs::main_asks(&call.method) {
        tabs::from_main(call);
        return None;
    }
    if call.method.starts_with("previewProfile.") {
        runtime()
            .preview
            .profile(profiles::ProfileCall::from_main(call));
        return None;
    }
    let app_edit = call.method == "wc.op"
        && call.params["op"].as_str().is_some_and(commands::is_edit)
        && call.params["wcId"]
            .as_u64()
            .is_some_and(surface::hosts_preview);
    let preview = app_edit || {
        let registry = runtime().registry.lock().expect("registry");
        match call.method.as_str() {
            "view.create" | "view.op" => true,
            "session.create" | "session.op" => {
                call.params["partition"].as_str().is_some_and(|partition| {
                    !partition.is_empty()
                        && partition != "app"
                        && !partition.starts_with("persist:")
                })
            }
            "win.create" => {
                call.params
                    .pointer("/options/webPreferences/offscreen")
                    .and_then(Value::as_bool)
                    == Some(true)
            }
            "win.op" => call.params["winId"]
                .as_u64()
                .and_then(|win| registry.by_window(win))
                .is_some_and(|page| page.kind == Kind::PreviewOffscreen),
            "wc.op" | "wc.cdp.attach" | "wc.cdp.detach" | "wc.cdp.send" | "wc.input"
            | "wc.frame" => call.params["wcId"]
                .as_u64()
                .is_some_and(|wc| registry.is_preview(wc)),
            _ => false,
        }
    };
    if !preview {
        return Some(call);
    }
    if matches!(call.method.as_str(), "view.create" | "win.create") {
        let reserved = (|| {
            let wc = crate::number(&call.params, "wcId")?;
            let mut registry = runtime().registry.lock().expect("registry");
            if call.method == "view.create" {
                registry.create_view(crate::number(&call.params, "viewId")?, wc)
            } else {
                registry.create_offscreen(crate::number(&call.params, "winId")?, wc)
            }
            .map_err(|error| WireError::new("invalid", error))?;
            Ok::<(), WireError>(())
        })();
        if let Err(error) = reserved {
            call.err(&error.code, error.message);
            return None;
        }
    }
    runtime().preview.submit(call);
    None
}

fn iframe_sessions(pages: &Pages, wc: u64) -> Vec<String> {
    pages
        .routes
        .lock()
        .expect("Preview routes")
        .iter()
        .filter(|(_, route)| route.wc == wc && route.debugger.is_none() && route.iframe)
        .map(|(session, _)| session.clone())
        .collect()
}
fn request_refresh(entry: &Entry, key: native::SurfaceKey, flags: u8) {
    entry.refresh_flags.fetch_or(flags, Ordering::SeqCst);
    if !entry.refresh_queued.swap(true, Ordering::SeqCst)
        && runtime()
            .preview
            .native(NativeTask::Refresh { key })
            .is_err()
    {
        entry.refresh_queued.store(false, Ordering::SeqCst);
    }
}
async fn native_task(pages: &Arc<Pages>, task: NativeTask) {
    let key = match &task {
        NativeTask::Input { key, .. }
        | NativeTask::Accessibility { key, .. }
        | NativeTask::Refresh { key }
        | NativeTask::Failure { key, .. } => *key,
    };
    let Ok(entry) = pages.entry(key.wc) else {
        return;
    };
    let refresh = matches!(&task, NativeTask::Refresh { .. });
    if surface::key(key.wc).ok() != Some(key) {
        if refresh {
            entry.refresh_queued.store(false, Ordering::SeqCst);
            if let Ok(current) = surface::key(key.wc) {
                request_refresh(&entry, current, TEXT | AX);
            }
        }
        return;
    }
    let browser = &Arc::clone(&entry.browser);
    let result = async {
        match task {
            NativeTask::Input {
                input,
                focus,
                geometry,
                ..
            } => {
                let input = input::from_surface(input, geometry)?;
                let released = match &input {
                    native::Input::Mouse {
                        kind: native::MouseKind::Up,
                        ..
                    } => Some("mouseUp"),
                    native::Input::Key {
                        kind: native::KeyKind::Up,
                        ..
                    } => Some("keyUp"),
                    _ => None,
                };
                if matches!(
                    &input,
                    native::Input::Ime { .. }
                        | native::Input::CancelIme
                        | native::Input::CommitText { .. }
                ) {
                    let fresh;
                    let focused = match focus.as_deref() {
                        Some(focused) => focused,
                        None => {
                            if matches!(
                                &input,
                                native::Input::Ime {
                                    replacement: Some(_),
                                    ..
                                } | native::Input::CommitText {
                                    replacement: Some(_),
                                    ..
                                }
                            ) {
                                return Err(WireError::new(
                                    "focus-unavailable",
                                    "Native replacement has no original text snapshot",
                                ));
                            }
                            let sessions = iframe_sessions(pages, key.wc);
                            fresh = frame_scope::focused_target(
                                browser,
                                &entry.page.session_id,
                                &sessions,
                                key,
                            )
                            .await?;
                            &fresh
                        }
                    };
                    let target = target::Target::focused(browser, focused, key);
                    input::apply(&target, input, 1.0).await?;
                } else {
                    let target = target::Target::guarded(browser, &entry.page.session_id, key);
                    input::apply(&target, input, 1.0).await?;
                }
                if let Some(kind) = released {
                    wc_event(key.wc, "input-event", json!([{"type":kind}]));
                }
                request_refresh(&entry, key, TEXT);
            }
            NativeTask::Accessibility {
                generation,
                target: node,
                action,
                ..
            } => {
                if generation != key.generation {
                    return Err(WireError::new("gone", "native AX snapshot ended"));
                }
                let snapshot = entry
                    .ax_snapshot
                    .lock()
                    .expect("native AX snapshot")
                    .clone()
                    .filter(|snapshot| snapshot.key == key && snapshot.generation == generation)
                    .ok_or_else(|| WireError::new("gone", "native AX snapshot ended"))?;
                let sessions = iframe_sessions(pages, key.wc);
                let frame = node
                    .frame_id
                    .clone()
                    .ok_or_else(|| WireError::new("invalid", "native AX frame missing"))?;
                let session = frame_scope::resolve_session(
                    browser,
                    &entry.page.session_id,
                    &sessions,
                    &frame,
                )
                .await?;
                let target = target::Target::frame(browser, session, &frame, key);
                accessibility::action(&target, &snapshot, node, action).await?;
                request_refresh(&entry, key, TEXT | AX);
            }
            NativeTask::Refresh { .. } => {
                let flags = entry.refresh_flags.swap(0, Ordering::SeqCst);
                let Some(geometry) = surface::geometry(&entry)
                    .map_err(|error| WireError::new("native-surface", error.to_string()))?
                else {
                    entry.refresh_flags.fetch_or(flags, Ordering::SeqCst);
                    entry.refresh_queued.store(false, Ordering::SeqCst);
                    return Ok(());
                };
                let sessions = iframe_sessions(pages, key.wc);
                if flags & AX != 0 {
                    let snapshot = Arc::new(
                        frame_scope::snapshot(
                            browser,
                            &entry.page.session_id,
                            &sessions,
                            key,
                            geometry,
                        )
                        .await?,
                    );
                    if surface::key(key.wc).ok() != Some(key) {
                        return Err(WireError::new("gone", "native AX document ended"));
                    }
                    *entry.ax_snapshot.lock().expect("native AX snapshot") =
                        Some(Arc::clone(&snapshot));
                    surface::accessibility(Arc::clone(&entry), snapshot, geometry).await?;
                }
                if flags & TEXT != 0 {
                    let marked = entry.document.lock().expect("Preview document").marked;
                    let snapshot = frame_scope::text_state(
                        browser,
                        &entry.page.session_id,
                        &sessions,
                        key,
                        geometry,
                        marked,
                    )
                    .await?;
                    if surface::key(key.wc).ok() != Some(key) {
                        return Err(WireError::new("gone", "native text document ended"));
                    }
                    {
                        let mut document = entry.document.lock().expect("Preview document");
                        document.selection = snapshot.state.selection;
                        document.marked = snapshot.state.marked;
                    }
                    surface::text(Arc::clone(&entry), snapshot, geometry).await?;
                }
                entry.refresh_queued.store(false, Ordering::SeqCst);
                if entry.refresh_flags.load(Ordering::SeqCst) != 0 {
                    request_refresh(&entry, key, 0);
                }
            }
            NativeTask::Failure { message, .. } => {
                return Err(WireError::new("native-surface", message));
            }
        }
        Ok::<(), WireError>(())
    }
    .await;
    if let Err(error) = result {
        if refresh {
            entry.refresh_queued.store(false, Ordering::SeqCst);
            if let Ok(current) = surface::key(key.wc) {
                if current != key {
                    request_refresh(&entry, current, TEXT | AX);
                } else if entry.refresh_flags.load(Ordering::SeqCst) != 0 {
                    request_refresh(&entry, current, 0);
                }
            }
        }
        if surface::key(key.wc).ok() == Some(key) {
            crate::log::log(
                "preview.native.failed",
                json!({"wcId":key.wc,"code":error.code,"message":error.message}),
            );
            wc_event(
                key.wc,
                "native-error",
                json!([{"code":error.code,"message":error.message}]),
            );
        }
    }
}

#[cfg(test)]
mod devtools_tests {
    use super::{WireError, close_each, devtools_admissible, devtools_first};

    #[test]
    fn devtools_views_close_before_the_pages_they_inspect() {
        // Inspected pages listed first (a HashMap's order is any order): their DevTools still go first.
        assert_eq!(
            devtools_first(vec![
                (1, false),
                (2, false),
                (7, true),
                (3, false),
                (9, true)
            ]),
            vec![7, 9, 1, 2, 3]
        );
        assert_eq!(devtools_first(vec![(4, false), (5, false)]), vec![4, 5]);
    }

    #[test]
    fn a_page_already_gone_counts_as_closed_and_other_failures_are_named() {
        let run = |answers: Vec<(u64, Option<&'static str>)>| {
            let order = answers.iter().map(|(wc, _)| *wc).collect();
            tauri::async_runtime::block_on(close_each(order, |wc| {
                let code = answers.iter().find(|(id, _)| *id == wc).unwrap().1;
                async move { code.map_or(Ok(()), |code| Err(WireError::new(code, "ended"))) }
            }))
        };
        // A DevTools view Chromium already dropped with its page is closed, not a failed teardown.
        assert_eq!(run(vec![(7, Some("gone")), (1, None)]), Ok(()));
        assert_eq!(
            run(vec![(7, Some("gone")), (1, Some("cleanup")), (2, None)]),
            Err("page 1: ended".to_owned())
        );
    }

    #[test]
    fn a_page_gets_one_devtools_view_in_its_own_partition_and_devtools_get_none() {
        assert!(devtools_admissible(false, "preview-1", "preview-1", false).is_ok());
        for (is_devtools, partition, open) in [
            (true, "preview-1", false),
            (false, "preview-visual-1", false),
            (false, "preview-1", true),
        ] {
            assert_eq!(
                devtools_admissible(is_devtools, "preview-1", partition, open)
                    .unwrap_err()
                    .code,
                "denied"
            );
        }
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use crate::registry::Registry;

    #[test]
    fn a_visit_never_borrows_the_previous_title_while_the_new_read_is_pending() {
        let mut registry = Registry::default();
        registry.create_view(1, 2).unwrap();
        let page = registry.page_mut(2).unwrap();
        let mut pending = navigation::Pending::default();
        let a = "https://a.invalid/";
        let b = "https://b.invalid/";
        // The core preserves a previously saved title for B only on an empty title.
        for (url, binding) in [(b, "Saved B"), (a, "A"), (b, ""), (a, "A again"), (b, "")] {
            pending.committed(Some(routing::Panel::Web), url);
            update_location(page, url, false, false);
            if !binding.is_empty() {
                page.title = binding.to_owned();
            }
            update_location(page, &format!("{url}#section"), true, false);
            let visit = pending.stopped_visit(false).unwrap();
            assert_eq!((visit.as_str(), page.title.as_str()), (url, binding));
            assert!(pending.stopped_visit(false).is_none());
        }
    }

    async fn reply(
        identity: Identity,
        history: (bool, bool),
    ) -> (tokio::task::AbortHandle, Refresh) {
        let task = tokio::spawn(async move {
            Refresh {
                identity,
                task: tokio::task::id(),
                history: Some(history),
                title: Some("late title".into()),
                revision: 0,
                context: None,
            }
        });
        (task.abort_handle(), task.await.unwrap())
    }

    #[tokio::test]
    async fn download_start_without_commit_preserves_back_and_forward() {
        let mut registry = Registry::default();
        registry.create_view(1, 2).unwrap();
        for directions in [(true, false), (false, true), (true, true)] {
            let identity = registry.page(2).unwrap().identity;
            let (handle, mut result) = reply(identity, directions).await;
            let mut pending = Some(handle);
            // An onload download starts loading and then aborts without a new document.
            registry.invalidate(2).unwrap();
            assert!(result.take_current(&mut pending));
            assert!(result.apply(&mut registry));
            assert_eq!(result.history, Some(directions));
            assert_eq!(registry.page(2).unwrap().title, "");
            assert!(!result.take_current(&mut pending));
        }
    }

    #[tokio::test]
    async fn only_the_latest_refresh_of_a_live_page_can_publish() {
        let mut registry = Registry::default();
        registry.create_view(1, 2).unwrap();
        let identity = registry.page(2).unwrap().identity;
        let (handle, first) = reply(identity, (false, false)).await;
        let mut detached = Some(handle);
        Refresh::cancel(&mut detached);
        assert!(!first.take_current(&mut detached));
        let (_, second) = reply(registry.invalidate(2).unwrap(), (true, false)).await;
        let (last, mut latest) = reply(registry.invalidate(2).unwrap(), (true, true)).await;
        let mut pending = Some(last);
        assert!(!second.take_current(&mut pending));
        assert!(!first.take_current(&mut pending));
        assert!(latest.take_current(&mut pending));
        registry.begin_close(2).unwrap();
        assert!(!latest.apply(&mut registry));
    }
}

// A layout request can be waiting for a renderer that needs the first Fetch
// decision. The observer must consume the pause even if the surface is busy.
#[cfg(test)]
mod surface_tests {
    use super::*;

    #[tokio::test]
    async fn only_the_latest_document_can_consume_the_held_frame() {
        let mut updates = SurfaceUpdate::default();
        let mut work = tokio::task::JoinSet::new();
        let first = native::SurfaceKey {
            view: 1,
            wc: 2,
            generation: 1,
        };
        let second = native::SurfaceKey {
            generation: 2,
            ..first
        };
        let frame = |key, ack| native::EncodedFrame {
            key,
            ack,
            png: Arc::default(),
            pixel_width: 1,
            pixel_height: 1,
            scale: 1.,
            metadata: native::FrameMetadata {
                device_width: 1.,
                device_height: 1.,
                page_scale_factor: 1.,
                offset_top: 0.,
                scroll_offset_x: 0.,
                scroll_offset_y: 0.,
            },
        };
        assert_eq!(updates.dispatch(first, &mut work, async {}), None);
        let held = updates.pending.as_mut().unwrap();
        assert_eq!(held.retain(frame(first, 9)), None);
        assert_eq!(held.retain(frame(first, 10)), Some(9));
        assert_eq!(updates.dispatch(second, &mut work, async {}), Some(10));
        assert_eq!(work.len(), 1);
        let held = updates.pending.as_mut().unwrap();
        assert_eq!(held.retain(frame(second, 11)), None);
        assert_eq!(held.retain(frame(first, 12)), Some(12));
        assert!(updates.finish(first).is_none());
        let delivered = updates.finish(second).unwrap().frame.unwrap();
        assert_eq!((delivered.key, delivered.ack), (second, 11));
        assert!(updates.discard_frame().is_none());
        assert!(updates.finish(second).is_none());
        assert_eq!(updates.dispatch(second, &mut work, async {}), None);
        assert_eq!(
            updates.pending.as_mut().unwrap().retain(frame(second, 13)),
            None
        );
        assert_eq!(updates.discard_frame(), Some(13));
        assert_eq!(updates.discard_frame(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn first_navigation_precedes_the_layout_reply_and_ui_completion() {
        for layout_held in [true, false] {
            let mut registry = crate::registry::Registry::default();
            registry.create_view(1, 2).unwrap();
            let mut loads = navigation::Loads::default();
            loads.begin();
            let mut gate = loads.gate();
            let surface = Arc::new(view::SurfaceChange::new(2));
            let layout = if layout_held {
                Some(surface.lock("setBounds").await)
            } else {
                None
            };
            let (started, waiting) = oneshot::channel();
            let (reply, response) = oneshot::channel::<()>();
            let mut work = tokio::task::JoinSet::new();
            let lock = Arc::clone(&surface);
            let mut updates = SurfaceUpdate::default();
            let observer = async {
                let change = navigation::FrameChange::decode(
                    "Page.frameStartedLoading",
                    &json!({"frameId":"root"}),
                    true,
                    Some("root"),
                )
                .unwrap();
                let before = registry.page(2).unwrap().identity;
                let after = registry.invalidate(2).unwrap();
                loads.invalidate(change, before, after);
                let key = native::SurfaceKey {
                    wc: 2,
                    view: 1,
                    generation: after.generation,
                };
                assert_eq!(
                    updates.dispatch(key, &mut work, async move {
                        started.send(()).unwrap();
                        let _surface_change = lock.lock("synchronize").await;
                        lock.call("synchronize", response).await.unwrap();
                    }),
                    None
                );
                // The task has been polled and is blocked on the lock or the UI reply.
                waiting.await.unwrap();
                let params = json!({"resourceType":"Document", "requestId":"first"});
                let pause =
                    navigation::RootRequest::decode("Fetch.requestPaused", &params).unwrap();
                loads.observe(pause, after);
                after
            };
            let policy = async {
                let allowed =
                    tokio::time::timeout(Duration::from_secs(2), gate.wait("first")).await;
                // The renderer or UI can answer only when Fetch resumes or aborts.
                drop(layout);
                reply.send(()).unwrap();
                allowed
            };
            let (decision, identity) = tokio::join!(biased; policy, observer);
            assert_eq!(
                decision.expect("Fetch timed out behind layout"),
                Some(identity)
            );
            assert_eq!(gate.current("first"), Some(identity));
            while let Some(result) = work.join_next().await {
                result.unwrap();
            }
        }
    }
}
