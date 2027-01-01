//! The Preview's logical tab table (B3-50, #439): each app window's and paired viewer's tabs, which one is shown, and
//! the rules a Preview page lives by. Main's `preview/host.ts` held this table until here; the core now asks it
//! (`previewTabs.*`, `core_asks`) for `preview:command`, `preview:page`, the page a PDF, selection or stream is of, and a
//! deleted profile's tabs. The agent's browser relay on a page is the shell's too (`agent.rs`, B3-53 #444); the core carries
//! a paired host tab's port and relay tunnels.
//!
//! The table is one actor: every change runs as a job on one task in the order it came, as main's single thread ran
//! them. The shell's own events for the table's pages (`wc.event`, `wc.state`, `wc.navigate`, `wc.windowOpen`,
//! `wc.login`, `session.download`, and `wc.cdp.*` of a page the agent holds) and for the owners' windows reach it
//! through `native_sink`'s routes below; what waits (a page tool, a capture, the agent's relay) runs beside it and comes
//! back as another job.

mod agent;
pub(super) use agent::VaultGrant;
mod driver;
mod layout;
mod memory;
mod table;
#[cfg(test)]
mod tests;
mod tools;

use crate::native_sink::{Answer, EventRoute, RequestRoute};
use crate::wire::WireError;
use driver::{Driver, Job, Shell};
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use table::{Kind, Tabs, invalid, loopback_url, preview_url};
use tokio::sync::{broadcast, mpsc, oneshot};

/// `PREVIEW_STATE` (`src/shared/preview.ts`): the Preview's state to its window.
const PREVIEW_STATE: &str = "preview:state";
/// Widest region screenshot sent to the agent, in pixels.
const REGION_MAX_WIDTH: f64 = 1600.0;
/// A visual must hold still this long on screen before it is captured.
const CHECK_SETTLE: Duration = Duration::from_millis(300);
const CHECK_IMAGE_MAX: f64 = 1280.0;
const CAPTURE_POLL: Duration = Duration::from_millis(50);
const CAPTURE_MIN: Duration = Duration::from_millis(500);

static ACTOR: OnceLock<mpsc::UnboundedSender<Job>> = OnceLock::new();
/// Each owned page's main-frame navigation start or end: a page tool waiting on that document answers none.
static LEFT: OnceLock<broadcast::Sender<u64>> = OnceLock::new();

fn left() -> &'static broadcast::Sender<u64> {
    LEFT.get_or_init(|| broadcast::channel(256).0)
}

/// Runs `job` on the table, after every job already given.
fn run(job: Job) {
    let actor = ACTOR.get_or_init(|| {
        let (send, mut receive) = mpsc::unbounded_channel::<Job>();
        tauri::async_runtime::spawn(async move {
            let mut tabs = Tabs::new(Arc::new(Shell));
            while let Some(job) = receive.recv().await {
                job(&mut tabs);
            }
        });
        send
    });
    let _ = actor.send(job);
}

/// `work`'s answer, run on the table in its turn.
async fn with<T: Send + 'static>(
    work: impl FnOnce(&mut Tabs) -> T + Send + 'static,
) -> Result<T, WireError> {
    let (send, receive) = oneshot::channel();
    run(Box::new(move |tabs| {
        let _ = send.send(work(tabs));
    }));
    receive
        .await
        .map_err(|_| WireError::new("gone", "Preview tabs stopped"))
}

/// Which contents the table made (and whether the agent holds one), and the owners' renderers and windows:
/// read synchronously by the routes, which may run under the registry's lock and so never wait on the table.
mod owned {
    use super::driver::App;
    use std::collections::{HashMap, HashSet};
    use std::sync::{LazyLock, Mutex};

    #[derive(Default)]
    struct Owned {
        pages: HashMap<u64, bool>,
        renderers: HashSet<u64>,
        windows: HashMap<u64, usize>,
    }

    static OWNED: LazyLock<Mutex<Owned>> = LazyLock::new(Mutex::default);

    fn owned() -> std::sync::MutexGuard<'static, Owned> {
        OWNED.lock().expect("Preview tabs owned")
    }

    pub(super) fn own(wc: u64) {
        owned().pages.insert(wc, false);
    }
    pub(super) fn forget(wc: u64) {
        owned().pages.remove(&wc);
    }
    /// The agent's relay holds `wc` (its debugger is the agent's) or let it go.
    pub(super) fn hold(wc: u64, held: bool) {
        if let Some(entry) = owned().pages.get_mut(&wc) {
            *entry = held;
        }
    }
    pub(super) fn held(wc: u64) -> bool {
        owned().pages.get(&wc).copied().unwrap_or(false)
    }
    /// None for contents the table did not make; else whether the agent's relay holds them.
    pub(super) fn page(wc: u64) -> Option<bool> {
        owned().pages.get(&wc).copied()
    }
    pub(super) fn renderer(wc: u64) -> bool {
        owned().renderers.contains(&wc)
    }
    pub(super) fn window(win: u64) -> bool {
        owned().windows.contains_key(&win)
    }
    pub(super) fn owner(owner: i64, app: Option<App>, live: bool) {
        let Some(app) = app else {
            return;
        };
        let mut owned = owned();
        let renderer = owner.unsigned_abs();
        if live {
            owned.renderers.insert(renderer);
            *owned.windows.entry(app.win).or_default() += 1;
            return;
        }
        owned.renderers.remove(&renderer);
        if let Some(count) = owned.windows.get_mut(&app.win) {
            *count -= 1;
            if *count == 0 {
                owned.windows.remove(&app.win);
            }
        }
    }
}

// --- routes (native_sink) ---

fn wc_of(data: &Value) -> Option<u64> {
    data["wcId"].as_u64()
}

pub(crate) fn page_event(data: Value) -> EventRoute {
    let data = match super::routing::page_event(data) {
        EventRoute::Handled => return EventRoute::Handled,
        EventRoute::Fallback(data) => data,
    };
    let Some(wc) = wc_of(&data) else {
        return EventRoute::Fallback(data);
    };
    let name = data["name"].as_str().unwrap_or_default().to_owned();
    if owned::page(wc).is_some() {
        let leaves = name == "destroyed"
            || (name == "did-start-navigation"
                && data.pointer("/args/0/isMainFrame") == Some(&json!(true))
                && data.pointer("/args/0/isSameDocument") != Some(&json!(true)));
        if leaves {
            agent::leaving(wc);
            let _ = left().send(wc);
        }
        let args = data["args"].clone();
        run(Box::new(move |tabs| {
            tabs.on_event(wc, &name, &args);
            // The agent's relay hears the page's new address or title (stock's `tabUpdated`).
            if matches!(
                name.as_str(),
                "did-navigate" | "did-navigate-in-page" | "page-title-updated"
            ) && agent::holds(wc)
            {
                let mirror = tabs.mirror(Some(wc));
                agent::page(wc, &mirror.url, &mirror.title, true);
            }
        }));
        return EventRoute::Handled;
    }
    if owned::renderer(wc) && matches!(name.as_str(), "destroyed" | "did-start-navigation") {
        let args = data["args"].clone();
        run(Box::new(move |tabs| tabs.on_owner_event(wc, &name, &args)));
    }
    EventRoute::Fallback(data)
}

pub(crate) fn page_state(data: Value) -> EventRoute {
    let Some(wc) = wc_of(&data).filter(|wc| owned::page(*wc).is_some()) else {
        return EventRoute::Fallback(data);
    };
    run(Box::new(move |tabs| {
        tabs.on_state(wc, &data);
        if agent::holds(wc) {
            let mirror = tabs.mirror(Some(wc));
            agent::page(wc, &mirror.url, &mirror.title, false);
        }
    }));
    EventRoute::Handled
}

/// A debugger event of a page the table made: the agent's when it holds the page, else the Preview's own routing.
pub(crate) fn cdp_message(data: Value) -> EventRoute {
    let data = match super::routing::cdp_message(data) {
        EventRoute::Handled => return EventRoute::Handled,
        EventRoute::Fallback(data) => data,
    };
    match wc_of(&data) {
        Some(wc) if agent::holds(wc) => {
            agent::cdp_message(&data);
            EventRoute::Handled
        }
        _ => EventRoute::Fallback(data),
    }
}

/// The debugger of a page the agent holds let go (the page went away, or DevTools took it).
pub(crate) fn cdp_detached(data: Value) -> EventRoute {
    match wc_of(&data) {
        Some(wc) if agent::holds(wc) => {
            agent::cdp_detached(&data);
            EventRoute::Handled
        }
        _ => EventRoute::Fallback(data),
    }
}

/// `remotebytes.relay` on the shell's core connection: the agent's relay socket (`agent.rs`).
pub(crate) fn relay_event(data: &Value) {
    agent::core_socket_event(data);
}

pub(crate) fn window_state(data: Value) -> EventRoute {
    if let Some(win) = data["winId"].as_u64().filter(|win| owned::window(*win)) {
        let state = data.clone();
        run(Box::new(move |tabs| tabs.on_win_state(win, &state)));
    }
    EventRoute::Fallback(data)
}

pub(crate) fn window_event(data: Value) -> EventRoute {
    if let Some(win) = data["winId"].as_u64().filter(|win| owned::window(*win)) {
        let name = data["name"].as_str().unwrap_or_default().to_owned();
        if matches!(name.as_str(), "resize" | "closed") {
            run(Box::new(move |tabs| tabs.on_win_event(win, &name)));
        }
    }
    EventRoute::Fallback(data)
}

/// What the page itself starts (a link, `location`, a form, a meta refresh, a frame's load): a visual's page stays
/// inside its visual, a web page keeps to web addresses (and a paired host's tab to this computer's stand-ins).
pub(crate) fn navigate(p: Value, answer: Answer) -> RequestRoute {
    let Some(wc) = wc_of(&p).filter(|wc| owned::page(*wc).is_some()) else {
        return super::routing::navigate(p, answer);
    };
    let url = p["url"].as_str().unwrap_or_default().to_owned();
    let offer = p["kind"] == "will-frame-navigate" && p["isMainFrame"] == true;
    let destination = p["destination"].as_str().map(str::to_owned);
    run(Box::new(move |tabs| {
        let Some((owner, page)) = tabs.by_wc.get(&wc).cloned() else {
            answer(Ok(json!({"prevent":true})));
            return;
        };
        let Some(item) = tabs.hosts.get(&owner).and_then(|host| host.page(&page)) else {
            answer(Ok(json!({"prevent":true})));
            return;
        };
        if item.kind == Kind::Visual {
            let shown = item.visual.as_ref().map(|visual| visual.id.clone());
            let stays = table::visual_destination(shown.as_deref(), &url).is_some();
            answer(Ok(json!({"prevent":!stays})));
            if !stays && offer {
                offer_link(tabs, owner, page, url);
            }
            return;
        }
        // The core's word on the address: a web one goes, a refused one does not; a loopback one is this tab's rule.
        match destination.as_deref() {
            Some("web") => return answer(Ok(json!({"prevent":false}))),
            Some("refused") => return answer(Ok(json!({"prevent":true}))),
            _ => {}
        }
        let check = allowed(Arc::clone(&tabs.driver), owner, url, None);
        tabs.driver.spawn(Box::pin(async move {
            answer(Ok(json!({"prevent":check.await.is_none()})));
        }));
    }));
    RequestRoute::Handled
}

pub(crate) fn window_open(p: Value, answer: Answer) -> RequestRoute {
    let Some(wc) = wc_of(&p).filter(|wc| owned::page(*wc).is_some()) else {
        return super::routing::window_open(p, answer);
    };
    // Never a window of its own: a web page's popup becomes a tab, a visual's is offered.
    answer(Ok(json!({"action":"deny"})));
    let url = p["url"].as_str().unwrap_or_default().to_owned();
    run(Box::new(move |tabs| {
        let Some((owner, _)) = tabs.by_wc.get(&wc).cloned() else {
            return;
        };
        let check = allowed(Arc::clone(&tabs.driver), owner, url, None);
        tabs.driver.spawn(Box::pin(async move {
            let url = check.await;
            run(Box::new(move |tabs| tabs.window_open(wc, url)));
        }));
    }));
    RequestRoute::Handled
}

pub(crate) fn login(p: Value, answer: Answer) -> RequestRoute {
    let Some(wc) = wc_of(&p).filter(|wc| owned::page(*wc).is_some()) else {
        return super::routing::login(p, answer);
    };
    run(Box::new(move |tabs| tabs.login(wc, &p, answer)));
    RequestRoute::Handled
}

pub(crate) fn download(data: Value) -> EventRoute {
    let Some(wc) = wc_of(&data).filter(|wc| owned::page(*wc).is_some()) else {
        return super::routing::download(data);
    };
    let url = data["url"].as_str().unwrap_or_default().to_owned();
    let filename = data["filename"].as_str().unwrap_or_default().to_owned();
    let visual = data["panel"] == "visual";
    run(Box::new(move |tabs| {
        // A visual's download is never offered: its address could carry what the page read.
        let Some((owner, _)) = tabs.by_wc.get(&wc).cloned().filter(|_| !visual) else {
            return;
        };
        let check = allowed(Arc::clone(&tabs.driver), owner, url, None);
        tabs.driver.spawn(Box::pin(async move {
            let url = check.await;
            run(Box::new(move |tabs| tabs.download(wc, url, &filename)));
        }));
    }));
    EventRoute::Handled
}

/// The web address a web page may show, or None: http(s) only, and no loopback for a paired host's tab but this
/// computer's stand-ins for its tabs' dev servers (`remotebytes/ports.rs`). `remote` is the core's word
/// with a command; otherwise the core is asked now, and without an answer the last word stands.
fn allowed(
    driver: Arc<dyn Driver>,
    owner: i64,
    url: String,
    remote: Option<bool>,
) -> std::pin::Pin<Box<dyn Future<Output = Option<String>> + Send>> {
    Box::pin(async move {
        let safe = preview_url(&url)?;
        if !loopback_url(&safe) {
            return Some(safe);
        }
        let remote = match remote {
            Some(remote) => remote,
            None => match driver
                .core("preview.ownerRemote", json!({"owner":owner}))
                .await
            {
                Ok(remote) => remote != false,
                Err(_) => with(move |tabs| tabs.hosts.get(&owner).is_some_and(|host| host.remote))
                    .await
                    .unwrap_or(true),
            },
        };
        if !remote {
            return Some(safe);
        }
        let tunnelled = driver
            .core("preview.tunnelledLoopback", json!({"url":safe}))
            .await;
        matches!(tunnelled, Ok(Value::Bool(true))).then_some(safe)
    })
}

fn offer_link(tabs: &Tabs, owner: i64, page: String, url: String) {
    let check = allowed(Arc::clone(&tabs.driver), owner, url, None);
    tabs.driver.spawn(Box::pin(async move {
        let url = check.await;
        run(Box::new(move |tabs| tabs.offer_link(owner, &page, url)));
    }));
}

// --- the page tools ---

/// `method(...args)` of the page tools in their isolated world on `wc`'s main frame: its value, or null when the
/// document went (a main-frame navigation, the page's end) before it answered or the call failed.
async fn run_tool(driver: Arc<dyn Driver>, wc: u64, method: &str, args: Vec<Value>) -> Value {
    let code = tools::call(method, &args);
    run_script(driver, wc, code, || Some(())).await
}

async fn run_script<G>(
    driver: Arc<dyn Driver>,
    wc: u64,
    code: String,
    grant: impl FnOnce() -> Option<G>,
) -> Value {
    let mut leaving = left().subscribe();
    let evaluate = async {
        let cdp = |method: &str, params: Value| {
            driver.call(
                "wc.cdp.send",
                json!({"wcId":wc,"method":method,"params":params}),
            )
        };
        let tree = cdp("Page.getFrameTree", json!({})).await.ok()?;
        let frame = tree
            .pointer("/result/frameTree/frame/id")
            .or_else(|| tree.pointer("/frameTree/frame/id"))?
            .clone();
        let world = cdp(
            "Page.createIsolatedWorld",
            json!({"frameId":frame,"worldName":tools::WORLD}),
        )
        .await
        .ok()?;
        let context = result_of(&world)["executionContextId"].clone();
        let submitted = {
            let _guard = grant()?;
            cdp(
                "Runtime.evaluate",
                json!({"expression":code,"contextId":context,"awaitPromise":true,"returnByValue":true}),
            )
        };
        let evaluated = submitted.await.ok()?;
        let evaluated = result_of(&evaluated);
        if evaluated.get("exceptionDetails").is_some() {
            return None;
        }
        Some(
            evaluated
                .pointer("/result/value")
                .cloned()
                .unwrap_or(Value::Null),
        )
    };
    let gone = async {
        loop {
            match leaving.recv().await {
                Ok(left) if left == wc => return,
                Err(broadcast::error::RecvError::Closed) => std::future::pending::<()>().await,
                _ => {}
            }
        }
    };
    tokio::select! {
        value = evaluate => value.unwrap_or(Value::Null),
        () = gone => Value::Null,
    }
}

/// `wc.cdp.send`'s answer is `{result}`.
fn result_of(answer: &Value) -> &Value {
    answer.get("result").unwrap_or(answer)
}

async fn cdp(
    driver: &Arc<dyn Driver>,
    wc: u64,
    method: &str,
    params: Value,
) -> Result<Value, WireError> {
    let answer = driver
        .call(
            "wc.cdp.send",
            json!({"wcId":wc,"method":method,"params":params}),
        )
        .await?;
    Ok(result_of(&answer).clone())
}

/// A page tool whose answer nobody reads (the agent's pointer, Memory Saver's edit watch).
fn spawn_tool(tabs: &Tabs, wc: u64, method: &'static str, args: Vec<Value>) {
    let driver = Arc::clone(&tabs.driver);
    tabs.driver.spawn(Box::pin(async move {
        run_tool(driver, wc, method, args).await;
    }));
}

/// The link under the pointer while `page` is shown: one waiting call answers each change; a navigation ends it and
/// the next stop of loading starts it again.
fn spawn_hover(tabs: &Tabs, owner: i64, page: String, wc: u64) {
    let driver = Arc::clone(&tabs.driver);
    tabs.driver.spawn(Box::pin(async move {
        let mut last = String::new();
        loop {
            let href = run_tool(Arc::clone(&driver), wc, "hoverLink", vec![json!(last)]).await;
            let href = href.as_str().map(str::to_owned);
            let (page, seen) = (page.clone(), href.clone());
            let again = with(move |tabs| tabs.hover_seen(owner, &page, wc, seen.as_deref()))
                .await
                .unwrap_or(false);
            match href {
                Some(href) if again => last = href,
                _ => break,
            }
        }
    }));
}

// --- the screen ---

/// The primary screen's device pixels per DIP, for the viewers' offscreen pages; their pages are placed again.
fn fetch_host_scale(tabs: &Tabs) {
    let scale = tabs.driver.host_scale();
    tabs.driver.spawn(Box::pin(async move {
        let Some(scale) = scale.await.ok().and_then(|scale| scale.as_f64()) else {
            return;
        };
        run(Box::new(move |tabs| {
            if tabs.host_scale == scale {
                return;
            }
            tabs.host_scale = scale;
            let viewers: Vec<i64> = tabs
                .hosts
                .keys()
                .copied()
                .filter(|owner| *owner < 0)
                .collect();
            for owner in viewers {
                tabs.place(owner);
            }
        }));
    }));
}

/// The page's pixels as PNG (`Page.captureScreenshot`) of `rect` (CSS px) or its viewport, no wider than `width` and
/// no taller than `height`: a larger picture is taken again at the smaller scale (nothing here resizes a bitmap).
async fn capture(
    driver: &Arc<dyn Driver>,
    wc: u64,
    rect: Option<Value>,
    width: f64,
    height: Option<f64>,
) -> Option<(String, f64, f64)> {
    let clip = match rect.clone() {
        Some(rect) => rect,
        None => {
            let metrics = cdp(driver, wc, "Page.getLayoutMetrics", json!({}))
                .await
                .ok()?;
            let viewport = &metrics["cssVisualViewport"];
            json!({"x":0,"y":0,"width":viewport["clientWidth"],"height":viewport["clientHeight"]})
        }
    };
    let take = |scale: f64| {
        let mut params = json!({"format":"png","fromSurface":true});
        if rect.is_some() || scale != 1.0 {
            let mut clip = clip.clone();
            clip["scale"] = json!(scale);
            params["clip"] = clip;
        }
        let driver = Arc::clone(driver);
        async move {
            let shot = cdp(&driver, wc, "Page.captureScreenshot", params)
                .await
                .ok()?;
            let data = shot["data"].as_str()?.to_owned();
            let (w, h) = png_size(&data)?;
            Some((data, w, h))
        }
    };
    let first = take(1.0).await?;
    let ratio = [
        1.0,
        width / first.1,
        height.map_or(1.0, |height| height / first.2),
    ]
    .into_iter()
    .fold(f64::INFINITY, f64::min);
    if ratio >= 1.0 {
        return Some(first);
    }
    let target = layout::js_round(first.1 * ratio).max(1.0);
    let mut scale = target / first.1;
    for attempt in 0..2 {
        let taken = take(scale).await?;
        // A display with a pixel ratio above 1 captures wider than the scale says: once more, corrected.
        if taken.1 <= target * 1.02 || attempt == 1 {
            return Some(taken);
        }
        scale *= target / taken.1;
    }
    Some(first)
}

/// A PNG's width and height from its header (base64).
fn png_size(base64: &str) -> Option<(f64, f64)> {
    use base64::Engine as _;
    let head = base64::engine::general_purpose::STANDARD
        .decode(base64.get(..32)?)
        .ok()?;
    if head.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let word = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?) as f64);
    Some((word(16)?, word(20)?))
}

// --- Memory Saver ---

/// Memory Saver's free of the hidden tab `page`: refused when the tab is gone or shown, or a protection keeps it.
fn spawn_free(tabs: &mut Tabs, page: String, ticket: u64, urgent: bool) {
    let Some((owner, wc, mut facts)) = tabs.free_target(&page) else {
        tabs.memory_settled(ticket, false);
        return;
    };
    let gone = facts["gone"] == true;
    if !gone {
        tabs.watch_web_audio(owner, &page);
    }
    let driver = Arc::clone(&tabs.driver);
    tabs.driver.spawn(Box::pin(async move {
        if !gone {
            let read = run_tool(Arc::clone(&driver), wc, "memoryFacts", Vec::new());
            let history = cdp(&driver, wc, "Page.getNavigationHistory", json!({}));
            let audio = cdp(
                &driver,
                wc,
                "Runtime.evaluate",
                json!({"expression":table::WEB_AUDIO_PROBE,"returnByValue":true}),
            );
            let (read, history, audio) = tokio::join!(read, history, audio);
            facts["page"] = read;
            // Web Audio the page plays, read where Momo's wrapper counts every context made since the document
            // started; a document that began before the wrapper, or a read that failed, counts as playing.
            facts["webAudio"] = audio
                .ok()
                .and_then(|audio| audio.pointer("/result/value").cloned())
                .unwrap_or(Value::Null);
            // An entry a form made (or a reload of its result) would come back only as its address: it keeps the page.
            facts["post"] = history
                .ok()
                .and_then(|history| {
                    let index = history["currentIndex"].as_u64()? as usize;
                    let shown = history["entries"].as_array()?.get(index)?.clone();
                    Some(json!(matches!(
                        shown["transitionType"].as_str(),
                        Some("form_submit" | "reload")
                    )))
                })
                .unwrap_or(Value::Null);
        }
        facts["proactive"] = json!(!urgent);
        let kept = memory::protection(&facts).is_some();
        run(Box::new(move |tabs| {
            // Shown, closed or changed while it was read: it stays.
            let freed = !kept
                && tabs
                    .free_target(&page)
                    .is_some_and(|(now, current, _)| now == owner && current == wc)
                && tabs.free(owner, &page, wc);
            tabs.memory_settled(ticket, freed);
        }));
    }));
}

// --- what the core and main ask ---

/// The table's methods the core asks on the shell's port (`core_ipc::port_ask`).
pub(crate) fn core_asks(method: &str) -> bool {
    matches!(
        method,
        "previewTabs.command"
            | "previewTabs.page"
            | "previewTabs.pageTarget"
            | "previewTabs.closeProfileTabs"
            | "previewTabs.memory"
            | "previewTabs.visual"
    )
}

/// One core ask on the blocking pool.
pub(crate) fn core_ask(method: &str, params: &Value) -> Result<Value, WireError> {
    tokio::runtime::Handle::current().block_on(ask(method, params.clone()))
}

/// The core's own asks, from the stream fixture, which has no core.
pub(crate) fn main_asks(method: &str) -> bool {
    method.starts_with("previewTabs.")
}

pub(crate) fn from_main(call: crate::host::Call) {
    tauri::async_runtime::spawn(async move {
        let method = call.method.clone();
        match ask(&method, call.params.clone()).await {
            Ok(value) => call.ok(value),
            Err(error) => call.err(&error.code, error.message),
        }
    });
}

fn owner_of(params: &Value) -> Result<i64, WireError> {
    params["owner"]
        .as_i64()
        .filter(|owner| *owner != 0)
        .ok_or_else(|| invalid("Invalid preview owner"))
}

async fn ask(method: &str, params: Value) -> Result<Value, WireError> {
    match method {
        "previewTabs.command" => command(owner_of(&params)?, params).await,
        "previewTabs.page" => page(owner_of(&params)?, &params["request"]).await,
        "previewTabs.pageTarget" => {
            let owner = owner_of(&params)?;
            let purpose = params["purpose"].as_str().unwrap_or_default().to_owned();
            with(move |tabs| tabs.page_target(owner, &purpose)).await?
        }
        "previewTabs.closeProfileTabs" => {
            let id = params["id"]
                .as_str()
                .ok_or_else(|| invalid("Invalid Preview profile id"))?
                .to_owned();
            with(move |tabs| tabs.close_profile_tabs(&id)).await?;
            Ok(Value::Null)
        }
        // The core's memory watch read a critical level: one long-hidden page goes early.
        "previewTabs.memory" => {
            with(|tabs| tabs.memory_sample(Some("critical"))).await?;
            Ok(Value::Null)
        }
        "previewTabs.visual" => visual(params).await,
        _ => Err(WireError::new(
            "unsupported",
            format!("{method} is not a Preview tabs call"),
        )),
    }
}

/// Memory Saver's setting as stored (`src/shared/preview-memory-saver.ts`): on unless stored `false`, whole hours
/// hidden from 1 to 168, 4 by default.
fn saver_policy(values: &Value) -> (bool, i64) {
    let hours = values["previewMemorySaverHours"]
        .as_f64()
        .map_or(4, |hours| hours.round().clamp(1.0, 168.0) as i64);
    (values["previewMemorySaver"] != false, hours * 3_600_000)
}

/// The prefs the shell watches (`last_close.rs`) were read or changed.
pub(crate) fn saver_prefs(values: &Value) {
    let (enabled, idle_ms) = saver_policy(values);
    run(Box::new(move |tabs| {
        tabs.memory_configure(enabled, idle_ms)
    }));
}

/// The computer sleeps or woke: a page's hidden time counts awake hours only.
pub(crate) fn power(name: &str) {
    if let kind @ ("suspend" | "resume") = name {
        let kind = kind.to_owned();
        run(Box::new(move |tabs| tabs.memory_change(&kind)));
    }
}

async fn command(owner: i64, params: Value) -> Result<Value, WireError> {
    let request = params["request"].clone();
    let action = request["action"]
        .as_str()
        .ok_or_else(|| invalid("Invalid preview command"))?
        .to_owned();
    if action == "dispose" {
        with(move |tabs| tabs.dispose(owner)).await?;
        return Ok(table::empty_preview());
    }
    // The core's word on the owner's shown tab, and on the tab a visual or the agent is for.
    let remote = params["remote"] == true;
    let tab_remote = params["tabRemote"] == true;
    if action == "agentPrepare" {
        return with(move |tabs| tabs.prepare_agent(owner, &request)).await?;
    }
    if action == "agentStop" {
        return with(move |tabs| {
            tabs.stop_agent(owner);
            tabs.window_state(owner)
        })
        .await;
    }
    if action == "agentStart" {
        // Register on the table turn that publishes the grant. Takeover can
        // then revoke it even while endpoint validation is pending.
        let (link, connection) = with(move |tabs| {
            tabs.claim_agent(owner, &request)?;
            let mut request = request;
            let empty = !tabs.hosts.contains_key(&owner);
            tabs.begin(owner, "agentStart", remote)?;
            if empty && request["pageId"] == "" {
                request["pageId"] = json!(tabs.hosts[&owner].active);
            }
            let (link, mut relay) = tabs.agent_begin(owner, &request)?;
            relay["remote"] = json!(tab_remote);
            let connection = serde_json::from_value::<agent::Start>(relay)
                .map_err(|_| invalid("Invalid agent start"))
                .and_then(|start| {
                    agent::register(Arc::clone(&tabs.driver), start, agent_reports())
                });
            Ok::<_, WireError>((link, connection))
        })
        .await??;
        let result = match connection {
            Ok(connect) => connect.await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            with(move |tabs| tabs.agent_failed(owner, link)).await?;
            return Err(error);
        }
        return with(move |tabs| tabs.window_state(owner)).await;
    }
    let begun = action.clone();
    let driver = with(move |tabs| {
        tabs.begin(owner, &begun, remote)
            .map(|()| Arc::clone(&tabs.driver))
    })
    .await??;
    match action.as_str() {
        "colorScheme" => {
            let scheme = request["scheme"].as_str().unwrap_or_default().to_owned();
            if !matches!(scheme.as_str(), "system" | "light" | "dark") {
                return Err(invalid("Unknown color scheme"));
            }
            let (page, wc) = with(move |tabs| {
                let host = &tabs.hosts[&owner];
                (host.active.clone(), host.active().wc)
            })
            .await?;
            let wc = wc.ok_or_else(|| invalid("No page to work on"))?;
            // Chromium's media emulation on the page's own session: the agent's debugger neither sees nor undoes it,
            // and it outlives navigation.
            let value = if scheme == "system" {
                ""
            } else {
                scheme.as_str()
            };
            cdp(
                &driver,
                wc,
                "Emulation.setEmulatedMedia",
                json!({"features":[{"name":"prefers-color-scheme","value":value}]}),
            )
            .await?;
            with(move |tabs| tabs.publish(owner, &page, |state| state.color_scheme = scheme))
                .await?;
        }
        "showVisual" | "openVisual" | "restoreVisuals" => {
            if tab_remote {
                return Err(invalid("Visuals are for tabs on this computer"));
            }
            let mut ready = with(move |tabs| tabs.hosts[&owner].sessions.ready.clone()).await?;
            let proxied = ready
                .wait_for(Option::is_some)
                .await
                .map_err(|_| WireError::new("gone", "Preview session ended"))?
                .clone()
                .expect("set");
            proxied.map_err(|message| WireError::new("failed", message))?;
            let views = params["views"]
                .as_array()
                .cloned()
                .ok_or_else(|| invalid("Missing visual pages from the core"))?;
            let show_first = action != "restoreVisuals" || request["show"] == true;
            let every = action != "restoreVisuals";
            with(move |tabs| -> Result<(), WireError> {
                if !tabs.hosts.contains_key(&owner) {
                    return Err(invalid("Preview was closed"));
                }
                for (index, view) in views.iter().enumerate() {
                    tabs.show_visual(owner, view, every || (show_first && index == 0))?;
                }
                Ok(())
            })
            .await??;
        }
        "load" | "newTab" => {
            let url = match request["url"].as_str() {
                Some(url) => {
                    let url =
                        allowed(Arc::clone(&driver), owner, url.to_owned(), Some(remote)).await;
                    if url.is_none() && action == "newTab" {
                        return Err(invalid("Preview URL unavailable"));
                    }
                    url
                }
                None if action == "load" => None,
                None => None,
            };
            with(move |tabs| tabs.command(owner, &request, url)).await??;
        }
        _ => with(move |tabs| tabs.command(owner, &request, None)).await??,
    }
    with(move |tabs| tabs.window_state(owner)).await
}

/// What the agent's relay tells the table: its activity, its end, or a dropped link that holds the page.
fn agent_reports() -> agent::Reporter {
    Arc::new(|link, report| {
        run(Box::new(move |tabs| match report {
            agent::Report::Activity {
                attached,
                last_action,
            } => tabs.agent_update(
                link,
                &json!({"attached":attached,"lastAction":last_action}),
                false,
            ),
            agent::Report::Ended { hold } => tabs.agent_update(link, &Value::Null, hold),
        }));
    })
}

async fn page(owner: i64, raw: &Value) -> Result<Value, WireError> {
    let (action, args) =
        table::page_request(raw).ok_or_else(|| invalid("Invalid Preview page request"))?;
    let action = action.to_owned();
    let (page, wc, driver, find) = with(move |tabs| {
        let (page, wc) = tabs.working_page(owner, "No page to work on")?;
        let find = tabs.hosts[&owner]
            .page(&page)
            .and_then(|page| page.find.clone());
        Ok::<_, WireError>((page, wc, Arc::clone(&tabs.driver), find))
    })
    .await??;
    if action == "findStop" || (action == "find" && args[0].as_str().is_some_and(str::is_empty)) {
        with(move |tabs| tabs.set_find(owner, &page, None)).await?;
        run_tool(driver, wc, "findStop", Vec::new()).await;
        return Ok(Value::Null);
    }
    if action == "find" {
        let query = args[0].as_str().unwrap_or_default().to_owned();
        let step = args[1].as_i64().unwrap_or_default();
        // The page keeps nothing between calls: the table says which match to show, the page wraps it around its count.
        let index = match find {
            Some((last, index)) if step != 0 && last == query => index + step,
            _ => 0,
        };
        let found = run_tool(driver, wc, "find", vec![json!(query), json!(index)]).await;
        let kept = found["active"]
            .as_i64()
            .map(|active| (query, (active - 1).max(0)));
        with(move |tabs| tabs.set_find(owner, &page, kept)).await?;
        return Ok(found);
    }
    let result = run_tool(Arc::clone(&driver), wc, &action, args).await;
    if action != "region" || result.is_null() {
        return Ok(result);
    }
    let rect = &result["rect"];
    // CSS pixels → the view's DIPs.
    let factor = with(move |tabs| tabs.mirror(Some(wc)).zoom).await?;
    let num = |key: &str| rect[key].as_f64().unwrap_or_default() * factor;
    let clip = json!({
        "x": layout::js_round(num("left")), "y": layout::js_round(num("top")),
        "width": layout::js_round(num("width")).max(1.0), "height": layout::js_round(num("height")).max(1.0),
    });
    let (image, _, _) = capture(&driver, wc, Some(clip), REGION_MAX_WIDTH, None)
        .await
        .ok_or_else(|| WireError::new("failed", "The region could not be captured"))?;
    Ok(json!({"image":image,"elements":result["elements"]}))
}

/// The pages showing a visual, for `gui_visualize` (the core's `ipc::preview::Visualize`): close, inspect, choose, capture
/// and flag.
async fn visual(params: Value) -> Result<Value, WireError> {
    let id = params["visual"]
        .as_str()
        .ok_or_else(|| invalid("Invalid visual"))?
        .to_owned();
    match params["op"].as_str().unwrap_or_default() {
        "close" => {
            with(move |tabs| tabs.close_visual(&id)).await?;
            Ok(Value::Null)
        }
        "inspect" => with(move |tabs| tabs.inspect_visual(&id)).await,
        "flag" => {
            let version = params["version"].as_u64().unwrap_or_default();
            with(move |tabs| tabs.flag_visual(&id, version, &params["problem"])).await?;
            Ok(Value::Null)
        }
        "choose" => choose(id, params["timeoutMs"].as_u64().unwrap_or_default()).await,
        "capture" => {
            let version = params["version"].as_u64().unwrap_or_default();
            let budget = Duration::from_millis(params["budgetMs"].as_u64().unwrap_or_default());
            let appear = Duration::from_millis(params["appearMs"].as_u64().unwrap_or_default());
            capture_visual(id, version, budget, appear).await
        }
        _ => Err(invalid("Invalid visual call")),
    }
}

async fn choose(visual: String, timeout_ms: u64) -> Result<Value, WireError> {
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    let find = visual.clone();
    let Some((owner, page, wc, driver)) = with(move |tabs| {
        let (owner, page) = tabs.find_visual(&find)?;
        let wc = tabs.hosts[&owner].page(&page)?.wc?;
        Some((owner, page, wc, Arc::clone(&tabs.driver)))
    })
    .await?
    else {
        return Ok(json!("none"));
    };
    // C143: the agent's browser (or any debugger) on the page could click for the person.
    let (held_page, held_owner) = (page.clone(), owner);
    let held = move || {
        let page = held_page.clone();
        with(move |tabs| tabs.held(held_owner, &page))
    };
    if held().await? {
        return Ok(json!("agent"));
    }
    loop {
        if tokio::time::Instant::now() >= deadline {
            return Ok(json!("timeout"));
        }
        let picked = tokio::time::timeout_at(
            deadline,
            run_tool(Arc::clone(&driver), wc, "choose", Vec::new()),
        )
        .await;
        let Ok(picked) = picked else {
            spawn_detached(Arc::clone(&driver), wc, "cancel");
            return Ok(json!("timeout"));
        };
        let (still, loading) = {
            let (page, visual) = (page.clone(), visual.clone());
            with(move |tabs| {
                let item = tabs.hosts.get(&owner).and_then(|host| host.page(&page));
                let still = item.is_some_and(|item| {
                    item.wc == Some(wc)
                        && item.visual.as_ref().is_some_and(|shown| shown.id == visual)
                });
                (still, tabs.mirror(Some(wc)).loading)
            })
            .await?
        };
        if !still {
            return Ok(json!("closed"));
        }
        if picked.is_null() {
            // A new version (or a reload) replaced the document: wait on the next one.
            if !loading {
                return Ok(json!("closed"));
            }
            while tokio::time::Instant::now() < deadline {
                tokio::time::sleep(CAPTURE_POLL).await;
                let settled = with(move |tabs| {
                    !tabs.by_wc.contains_key(&wc) || !tabs.mirror(Some(wc)).loading
                })
                .await?;
                if settled {
                    break;
                }
            }
            continue;
        }
        if held().await? {
            return Ok(json!("agent"));
        }
        // Only a click the person made counts: a script's is not trusted, and a trusted one needs a real release on
        // this page just now.
        let (input_page, now) = (page.clone(), driver.now());
        let fresh = with(move |tabs| {
            tabs.hosts
                .get(&owner)
                .and_then(|host| host.page(&input_page))
                .is_some_and(|item| now - item.last_input <= table::GESTURE_WINDOW_MS)
        })
        .await?;
        if fresh {
            return Ok(picked);
        }
    }
}

fn spawn_detached(driver: Arc<dyn Driver>, wc: u64, method: &'static str) {
    let spawner = Arc::clone(&driver);
    spawner.spawn(Box::pin(async move {
        run_tool(driver, wc, method, Vec::new()).await;
    }));
}

async fn capture_visual(
    visual: String,
    version: u64,
    budget: Duration,
    appear: Duration,
) -> Result<Value, WireError> {
    let started = tokio::time::Instant::now();
    let deadline = started + budget;
    let shown = |loaded: bool| {
        let visual = visual.clone();
        with(move |tabs| {
            tabs.on_screen_visual(&visual, version, loaded)
                .map(|(_, page, wc)| (page, wc, Arc::clone(&tabs.driver)))
        })
    };
    loop {
        if let Some((page, wc, driver)) = shown(true).await? {
            tokio::time::sleep(CHECK_SETTLE).await;
            // A reload, a newer version or a tab switch during the settle starts the wait again.
            if shown(true)
                .await?
                .is_some_and(|(again, current, _)| again == page && current == wc)
            {
                // Only this page's own pixels: the app window and the person's other windows are never captured.
                let wait = deadline
                    .saturating_duration_since(tokio::time::Instant::now())
                    .max(CAPTURE_MIN);
                let picture = tokio::time::timeout(
                    wait,
                    capture(&driver, wc, None, CHECK_IMAGE_MAX, Some(CHECK_IMAGE_MAX)),
                )
                .await;
                return Ok(match picture {
                    Ok(Some((data, width, height)))
                        if width > 0.0 && height > 0.0 && width.max(height) <= CHECK_IMAGE_MAX =>
                    {
                        json!({"data":data,"mimeType":"image/png"})
                    }
                    _ => Value::Null,
                });
            }
        } else if shown(false).await?.is_none() && started.elapsed() >= appear {
            // No window put it on screen within what the caller allows: waiting longer would only delay the tool.
            return Ok(Value::Null);
        }
        if tokio::time::Instant::now() + CAPTURE_POLL >= deadline {
            return Ok(Value::Null);
        }
        tokio::time::sleep(CAPTURE_POLL).await;
    }
}
