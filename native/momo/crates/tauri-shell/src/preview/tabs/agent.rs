//! The agent's browser relay on a Preview page (B3-53, #444; main's `agent-host.ts` and `agent-relay.ts` until here).
//! The page plays stock omp's companion Chrome extension (`tools/browser/relay/`): when the panel lets an agent in, the
//! table names the page (`Tabs::agent_begin`) and this module dials the relay, says hello, and carries out the relay's
//! frames on the page's own debugger (`wc.cdp.attach|detach|send`, the Preview service's local calls).
//!
//! The rules are the core's (`preview.agentRelay`, services `browsing/relay.rs`): which endpoint may be dialled, the
//! wording of every frame, which CDP commands and sessions the agent may reach, a persistent profile's cookies. This
//! side only orders the frames and runs the steps.
//!
//! - **A tab on this computer.** The relay listens on this computer's loopback; the core's socket reaches it
//!   (`remotebytes.relayOpen`, its frames as `remotebytes.relay` events on the shell's connection, `relaySend` and
//!   `relayClose` pushes). Once attached, the debugger's events
//!   go from the Preview service straight to that socket (`preview.localRelayEvent`, the attachment's binding).
//! - **A tab on a paired host.** Its relay is on the host's loopback. The core resolves the tab in the owner's
//!   window and carries the socket over the authenticated link (`preview.pairedRelayOpen`). The core prepares each
//!   debugger event (`preview.relayFrame`); Target membership changes keep the sessions checkpoint here. A dropped link
//!   holds the page for the panel to dial again.
//!
//! Each link handles what reaches it (a relay frame, a debugger event, its end, a page update) on one task in arrival
//! order, as main's single thread did; a command the relay asked for runs beside it and answers when it ends.

use super::driver::Driver;
use crate::wire::WireError;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::mpsc;

/// The agent's activity reaches the panel at most this often.
const ACTIVITY: Duration = Duration::from_millis(250);
/// A screenshot waits at most this long for the agent's pointer to leave the picture.
const CURSOR_HIDE_WAIT: Duration = Duration::from_millis(300);
/// Use one sequence on the shell connection for local and paired relay sockets.
const FIRST_SOCKET: u64 = 1 << 40;

static NEXT_SOCKET: AtomicU64 = AtomicU64::new(FIRST_SOCKET);
/// Each debugger attachment's number: the Preview service tags the attachment's events with it.
static NEXT_ATTACHMENT: AtomicU64 = AtomicU64::new(1);

/// What the table hears from a link.
#[derive(Debug, PartialEq)]
pub(super) enum Report {
    /// The agent holds the debugger (or not) and what it last did ("" keeps the last action shown).
    Activity { attached: bool, last_action: String },
    /// The relay ended; `hold`: a host tab's link dropped, so the page waits for the panel to dial again.
    Ended { hold: bool },
}

pub(super) type Reporter = Arc<dyn Fn(u64, Report) + Send + Sync>;

/// What the table names when it lets an agent in (`Tabs::agent_begin`).
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Start {
    pub(super) link: u64,
    pub(super) owner: i64,
    pub(super) wc: u64,
    pub(super) tab_id: String,
    /// The relay's endpoint and token as the tab's bridge answered them (none: refused).
    #[serde(default)]
    pub(super) url: String,
    #[serde(default)]
    pub(super) token: String,
    pub(super) page_url: String,
    pub(super) title: String,
    pub(super) persistent_profile: bool,
    /// The tab runs on a paired host: its relay is reached over the link, and this computer's addresses are not its.
    #[serde(default)]
    pub(super) remote: bool,
    #[serde(default)]
    pub(super) native: bool,
}

/// What reaches a link, handled in this order.
enum Item {
    /// A text frame the relay sent.
    Frame(String),
    /// A frame the core prepared from a debugger event of a host tab's page.
    Post(Value),
    /// A raw debugger event (a host tab's Target membership change).
    Event {
        method: String,
        params: Value,
        session: Option<String>,
    },
    /// The debugger let go of the page; `ours`: the relay asked for it.
    Detached { reason: String, ours: bool },
    /// The page navigated or retitled.
    Updated,
    /// A command's answer to word and post.
    Answer(Value),
}

#[derive(Clone, Copy, PartialEq)]
enum Socket {
    /// Asked of the core. Items wait in the channel until after hello.
    Opening,
    Open,
    Closed,
}

struct State {
    socket: Socket,
    /// The page's debugger is the agent's: its attachment number.
    attachment: Option<u64>,
    binding: Option<String>,
    /// Sessions this page's own debugger announced (a host tab's attachment), as the core last returned them.
    sessions: Vec<String>,
    relay_detaching: bool,
    disposed: bool,
    revision: u64,
    revoked: bool,
    url: String,
    title: String,
    latest: String,
    last_published: Option<tokio::time::Instant>,
    pending: bool,
}

struct Link {
    instance: String,
    start: Start,
    driver: Arc<dyn Driver>,
    report: Reporter,
    /// Socket on the core connection. Only a local tab binds its debugger to it directly.
    core_socket: u64,
    items: mpsc::UnboundedSender<Item>,
    state: Mutex<State>,
}

#[derive(Default)]
struct Links {
    by_link: HashMap<u64, Arc<Link>>,
    by_wc: HashMap<u64, u64>,
    by_socket: HashMap<u64, u64>,
}

static LINKS: LazyLock<Mutex<Links>> = LazyLock::new(Mutex::default);

fn links() -> MutexGuard<'static, Links> {
    LINKS.lock().expect("Preview agent links")
}

#[cfg(test)]
fn link(link: u64) -> Option<Arc<Link>> {
    links().by_link.get(&link).cloned()
}

fn on_page(wc: u64) -> Option<Arc<Link>> {
    let links = links();
    links
        .by_wc
        .get(&wc)
        .and_then(|link| links.by_link.get(link))
        .cloned()
}

/// Captured before a host step, usable only on this document and attachment.
/// Navigation, user takeover and detach synchronize with submission on State.
pub(in crate::preview) struct VaultGrant {
    link: Arc<Link>,
    app: super::driver::App,
    // Common host calls use the instance named by the core's private RPC.
    // Only a legacy stock call needs a live debugger attachment.
    binding: Option<String>,
    revision: u64,
}

impl VaultGrant {
    pub(in crate::preview) fn current(&self) -> bool {
        self.with_access(|| ()).is_some()
    }

    /// Read only the host's root frame, never a renderer-provided selector or
    /// a session supplied by the caller. A stale URL mirror cannot authorize a fill.
    pub(in crate::preview) async fn document(&self, url: &str) -> Option<String> {
        let reply = self
            .with_access(|| {
                self.link.driver.call(
                    "wc.cdp.send",
                    json!({"wcId":self.link.start.wc,"method":"Page.getFrameTree","params":{}}),
                )
            })?
            .await
            .ok()?;
        let root = &super::result_of(&reply)["frameTree"]["frame"];
        let loader = root["loaderId"].as_str()?;
        (self.current()
            && !loader.is_empty()
            && root["url"] == url
            && root.get("unreachableUrl").is_none()
            && root.get("urlFragment").is_none()
            && root.get("parentId").is_none()
            && root["securityOrigin"] == url::Url::parse(url).ok()?.origin().ascii_serialization())
        .then(|| loader.to_owned())
    }

    pub(in crate::preview) fn with_access<T>(&self, operation: impl FnOnce() -> T) -> Option<T> {
        let link = &self.link;
        if link.start.remote
            || link.start.owner <= 0
            || !link.driver.current(&self.app)
            || !super::owned::held(link.start.wc)
            || !link.live()
        {
            return None;
        }
        let state = link.state();
        (state.socket == Socket::Open
            && !state.disposed
            && !state.revoked
            && self.binding.as_ref().is_none_or(|binding| {
                state.attachment.is_some() && state.binding.as_ref() == Some(binding)
            })
            && state.revision == self.revision)
            .then(operation)
    }
}

impl Link {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("Preview agent")
    }

    fn live(&self) -> bool {
        links().by_link.contains_key(&self.start.link)
    }

    fn attached(&self) -> bool {
        let state = self.state();
        !state.disposed && state.attachment.is_some()
    }

    /// One FIFO for early frames, subsequent frames and debugger events.
    fn queue(&self, item: Item) {
        if self.state().socket != Socket::Closed {
            let _ = self.items.send(item);
        }
    }

    /// One frame to the relay.
    fn send(&self, frame: &Value) {
        let state = self.state();
        if state.revoked || state.socket != Socket::Open {
            return;
        }
        drop(state);
        let data = frame.to_string();
        let method = if self.start.remote {
            "preview.pairedRelaySend"
        } else {
            "remotebytes.relaySend"
        };
        self.driver
            .core_push(method, json!({"socket":self.core_socket,"data":data}));
    }

    async fn rule(&self, op: &str, params: Value) -> Result<Value, WireError> {
        self.driver
            .core("preview.agentRelay", json!({"op":op,"params":params}))
            .await
    }

    /// The page as the relay sees it.
    fn facts(&self) -> Value {
        let state = self.state();
        let url = if state.url.is_empty() {
            &self.start.page_url
        } else {
            &state.url
        };
        let title = if state.title.is_empty() {
            &self.start.title
        } else {
            &state.title
        };
        // A Preview page sets no user agent of its own (main's adopted page read "").
        json!({"id":self.start.wc,"url":url,"title":title,"userAgent":""})
    }

    async fn wc(&self, method: &str, mut params: Value) -> Result<Value, WireError> {
        params["wcId"] = json!(self.start.wc);
        self.driver.call(method, params).await
    }

    /// What the agent just did: `method` with its params and session ("" = it let go of the debugger, "attach" = it
    /// took it). Its mouse moves the pointer drawn on the page; a screenshot waits until that pointer is out of the
    /// picture.
    async fn activity(self: &Arc<Self>, method: &str, params: &Value, session: Option<&str>) {
        if method == "Input.dispatchMouseEvent"
            && session.is_none()
            && let Some(point) = mouse_point(params)
        {
            self.cursor(point);
        }
        let hold = (method == "Page.captureScreenshot" || method.is_empty()).then(|| {
            let driver = Arc::clone(&self.driver);
            let wc = self.start.wc;
            async move {
                let _ = tokio::time::timeout(
                    CURSOR_HIDE_WAIT,
                    super::run_tool(driver, wc, "cursor", vec![Value::Null]),
                )
                .await;
            }
        });
        let flush_now = {
            let mut state = self.state();
            if !method.is_empty() {
                method.clone_into(&mut state.latest);
            }
            if state.pending {
                None
            } else {
                let since = state.last_published.map(|at| at.elapsed());
                match since {
                    Some(since) if since < ACTIVITY => {
                        state.pending = true;
                        Some(ACTIVITY - since)
                    }
                    _ => Some(Duration::ZERO),
                }
            }
        };
        match flush_now {
            Some(Duration::ZERO) => self.publish(),
            Some(wait) => {
                let this = Arc::clone(self);
                self.driver.spawn(Box::pin(async move {
                    tokio::time::sleep(wait).await;
                    this.publish();
                }));
            }
            None => {}
        }
        if let Some(hold) = hold {
            hold.await;
        }
    }

    fn publish(&self) {
        let last_action = {
            let mut state = self.state();
            state.pending = false;
            state.last_published = Some(tokio::time::Instant::now());
            state.latest.clone()
        };
        if !self.live() {
            return;
        }
        (self.report)(
            self.start.link,
            Report::Activity {
                attached: self.attached(),
                last_action,
            },
        );
    }

    fn cursor(&self, point: Value) {
        let driver = Arc::clone(&self.driver);
        let wc = self.start.wc;
        self.driver.spawn(Box::pin(async move {
            super::run_tool(driver, wc, "cursor", vec![point]).await;
        }));
    }

    fn unbind(&self) -> Option<Value> {
        let binding = self.state().binding.take()?;
        Some(json!({"tab":self.start.wc,"binding":binding}))
    }

    /// Release the debugger and stop forwarding (taken back, stopped, or the relay went away).
    async fn dispose(&self) {
        let attached = {
            let mut state = self.state();
            if state.disposed {
                return;
            }
            state.disposed = true;
            state.attachment.take().is_some()
        };
        if let Some(unbind) = self.unbind() {
            let _ = self.rule("unbind", unbind).await;
        }
        if attached {
            // Already detached by the page going away.
            let _ = self.wc("wc.cdp.detach", json!({})).await;
        }
    }

    /// One item, in its turn.
    async fn handle(self: &Arc<Self>, item: Item) {
        match item {
            Item::Frame(frame) => self.frame(frame).await,
            Item::Post(frame) => self.send(&frame),
            Item::Event {
                method,
                params,
                session,
            } => {
                let sessions = self.state().sessions.clone();
                let step = self
                    .rule(
                        "event",
                        json!({"tab":self.start.wc,"method":method,"params":params,"sessionId":session,
                            "sessions":sessions,"persistentProfile":self.start.persistent_profile}),
                    )
                    .await;
                let Ok(step) = step else {
                    return;
                };
                if let Some(sessions) = step["sessions"].as_array() {
                    self.state().sessions = sessions
                        .iter()
                        .filter_map(|session| session.as_str().map(str::to_owned))
                        .collect();
                }
                if !step["post"].is_null() {
                    self.send(&step["post"]);
                }
            }
            Item::Detached { reason, ours } => {
                let ours = {
                    let mut state = self.state();
                    let ours = ours || state.relay_detaching;
                    state.relay_detaching = false;
                    state.sessions.clear();
                    ours
                };
                if let Some(params) = self.unbind() {
                    let _ = self.rule("unbind", params).await;
                }
                // The relay hears the detach when its next command fails otherwise.
                if let Ok(step) = self
                    .rule(
                        "detached",
                        json!({"tab":self.start.wc,"reason":reason,"relayInitiated":ours}),
                    )
                    .await
                {
                    self.send(&step["post"]);
                }
                self.activity("", &Value::Null, None).await;
            }
            Item::Updated => {
                if let Ok(frame) = self.rule("tabUpdated", self.facts()).await {
                    self.send(&frame);
                }
            }
            Item::Answer(answer) => {
                // The relay's own deadline answers the command otherwise.
                if let Ok(frame) = self.rule("answer", answer).await {
                    self.send(&frame);
                }
            }
        }
    }

    /// One relay → extension frame; `pong` and anything unknown are no RPC.
    async fn frame(self: &Arc<Self>, frame: String) {
        let (sessions, binding, disposed, revision) = {
            let state = self.state();
            (
                state.sessions.clone(),
                state.binding.clone(),
                state.disposed,
                state.revision,
            )
        };
        let step = self
            .rule(
                "rpc",
                json!({"frame":frame,"tab":self.start.wc,"sessions":sessions,"binding":binding,
                    "blockLoopback":self.start.remote,"persistentProfile":self.start.persistent_profile,
                    "disposed":disposed}),
            )
            .await;
        let Ok(step) = step else {
            return;
        };
        if step.is_null() {
            return;
        }
        if let Some(post) = step.get("post") {
            self.send(post);
            return;
        }
        let id = step["id"].clone();
        let this = Arc::clone(self);
        self.driver.spawn(Box::pin(async move {
            let outcome = match step["run"].as_str() {
                Some("preview") => this.preview(&step, revision).await,
                Some("vaultList" | "vaultFill") => Ok(this.vault(&step, binding, revision).await),
                _ => this.run(&step).await,
            };
            let answer = match outcome {
                Ok(result) => json!({"id":id,"result":result}),
                Err(error) => json!({"id":id,"error":error}),
            };
            let items = this.items.clone();
            let _ = items.send(Item::Answer(answer));
        }));
    }

    /// Vault steps never reach the shared page's debugger. A new document or
    /// attachment cannot inherit a prompt that was already on screen.
    async fn vault(
        self: &Arc<Self>,
        step: &Value,
        binding: Option<String>,
        revision: u64,
    ) -> Value {
        let listing = step["run"] == "vaultList";
        let common = step.get("grant").is_some();
        let refused = |code: &'static str| {
            let mut result = if listing {
                json!({"ids":[]})
            } else {
                json!({"success":false})
            };
            if common {
                result["code"] = code.into();
            }
            result
        };
        let binding = match step.get("grant") {
            Some(id) if id.as_str() == Some(self.instance.as_str()) => None,
            None if binding.is_some() => binding,
            _ => return refused("vault_grant_changed"),
        };
        let Some(app) = u64::try_from(self.start.owner)
            .ok()
            .and_then(|wc| self.driver.app(wc))
        else {
            return refused("vault_local_only");
        };
        let grant = VaultGrant {
            link: Arc::clone(self),
            app,
            binding,
            revision,
        };
        if !grant.current() {
            return refused("vault_grant_changed");
        }
        let Some(url) = self.facts()["url"].as_str().map(str::to_owned) else {
            return refused("vault_https_required");
        };
        if listing {
            return match super::super::vault::list(url, common, &grant).await {
                Ok(result) if grant.current() => result,
                Ok(_) => refused("vault_grant_changed"),
                Err(code) => refused(code),
            };
        }
        let Some(id) = step["reference"].as_str() else {
            return refused("vault_invalid_reference");
        };
        match super::super::vault::fill(app.win, url, id.to_owned(), grant).await {
            Ok(()) => json!({"success":true}),
            Err(code) => refused(code),
        }
    }

    /// Common GUI tools never attach a debugger or evaluate agent-provided code.
    async fn preview(self: &Arc<Self>, step: &Value, revision: u64) -> Result<Value, String> {
        let wc = self.start.wc;
        let grant = || {
            let state = self.state();
            (!state.revoked
                && !state.disposed
                && state.socket == Socket::Open
                && state.revision == revision
                && step["grant"].as_str() == Some(self.instance.as_str()))
            .then_some(state)
        };
        let refused = "Preview grant or document changed";
        // Driver::call submits synchronously. Takeover and submission share the
        // state lock, but no lock survives an await.
        let submit = |method: &str, params: Value| {
            let _guard = grant().ok_or(refused)?;
            Ok::<_, String>(self.driver.call(
                "wc.cdp.send",
                json!({"wcId":wc,"method":method,"params":params}),
            ))
        };
        drop(grant().ok_or(refused)?);
        let args = &step["params"];
        let action = args["action"].as_str().unwrap_or_default();
        self.activity(action, args, None).await;
        drop(grant().ok_or(refused)?);
        let selector = || args["selector"].clone();
        let (method, arguments) = match action {
            "navigate" => {
                let response = submit("Page.navigate", json!({"url":args["url"]}))?
                    .await
                    .map_err(|e| e.message)?;
                if let Some(error) = super::result_of(&response)["errorText"].as_str() {
                    return Err(error.into());
                }
                return Ok(json!({"ok":true}));
            }
            "inspect" => ("inspectElement", vec![selector()]),
            "annotate" => ("annotate", vec![selector(), args["text"].clone()]),
            "clear" => ("clearAnnotations", vec![]),
            "click" => ("locate", vec![selector()]),
            _ => return Err("Unknown Preview action".into()),
        };
        let code = super::tools::call(method, &arguments);
        let result = super::run_script(self.driver.clone(), wc, code, grant).await;
        drop(grant().ok_or(refused)?);
        if result.is_null() {
            return Err("Preview page or visible element unavailable".into());
        }
        if action != "click" {
            return Ok(result);
        }
        let x = result["x"].as_f64().ok_or("No click target")?;
        let y = result["y"].as_f64().ok_or("No click target")?;
        self.cursor(json!({"x":x,"y":y}));
        for kind in ["mousePressed", "mouseReleased"] {
            submit(
                "Input.dispatchMouseEvent",
                json!({"type":kind,"x":x,"y":y,"button":"left","clickCount":1}),
            )?
            .await
            .map_err(|e| e.message)?;
        }
        Ok(json!({"ok":true}))
    }

    async fn run(self: &Arc<Self>, step: &Value) -> Result<Value, String> {
        let failed = |error: WireError| error.message;
        if self.state().revoked {
            return Err("Preview is no longer shared".into());
        }
        match step["run"].as_str() {
            Some("attach") => {
                if self.facts()["url"].as_str().is_none_or(str::is_empty) {
                    // A never-loaded page has no renderer: page-domain commands would wait forever without one.
                    let _ = self
                        .wc(
                            "wc.op",
                            json!({"op":"loadURL","args":{"url":"about:blank"}}),
                        )
                        .await;
                }
                if self.state().disposed {
                    return Err("The preview stopped sharing this page".into());
                }
                if self.state().attachment.is_none() {
                    let attachment = NEXT_ATTACHMENT.fetch_add(1, Ordering::Relaxed);
                    let mut attach = json!({"previewRelay":attachment});
                    if !self.start.remote {
                        let socket = self.core_socket;
                        let binding = uuid().ok_or("Cannot create a Preview attachment")?;
                        self.rule(
                            "bind",
                            json!({"tab":self.start.wc,"socket":socket,"binding":binding,
                                "persistentProfile":self.start.persistent_profile}),
                        )
                        .await
                        .map_err(failed)?;
                        self.state().binding = Some(binding.clone());
                        attach["localRelay"] = json!(binding);
                    }
                    let submitted = {
                        let state = self.state();
                        (!state.revoked && !state.disposed && state.socket == Socket::Open).then(
                            || {
                                attach["wcId"] = json!(self.start.wc);
                                self.driver.call("wc.cdp.attach", attach)
                            },
                        )
                    };
                    let result = match submitted {
                        Some(reply) => reply.await.map_err(failed),
                        None => Err("Preview is no longer shared".into()),
                    };
                    let accepted = {
                        let mut state = self.state();
                        if result.is_ok()
                            && !state.revoked
                            && !state.disposed
                            && state.socket == Socket::Open
                        {
                            state.attachment = Some(attachment);
                            true
                        } else {
                            false
                        }
                    };
                    if !accepted {
                        if let Some(unbind) = self.unbind() {
                            let _ = self.rule("unbind", unbind).await;
                        }
                        result?;
                        // Takeover during attach: dispose could not see the new attachment yet.
                        let _ = self.wc("wc.cdp.detach", json!({})).await;
                        return Err("Preview is no longer shared".into());
                    }
                }
                self.activity("attach", &Value::Null, None).await;
                Ok(json!({}))
            }
            Some("detach") => {
                let attached = {
                    let mut state = self.state();
                    let attached = state.attachment.take().is_some();
                    if attached {
                        state.revision += 1;
                    }
                    state.relay_detaching |= attached;
                    attached
                };
                if attached {
                    let _ = self.wc("wc.cdp.detach", json!({})).await;
                    // Electron's detach is heard as the debugger's own `detach` event.
                    let _ = self.items.send(Item::Detached {
                        reason: "target closed".into(),
                        ours: true,
                    });
                }
                Ok(json!({}))
            }
            Some("send") => {
                let method = step["method"].as_str().unwrap_or_default();
                let params = step.get("params").cloned().unwrap_or(Value::Null);
                let session = step["sessionId"].as_str();
                if step["history"] == true {
                    let history = self
                        .debugger("Page.getNavigationHistory", None, session)
                        .await?;
                    let refused = self
                        .rule(
                            "history",
                            json!({"history":history,"params":params,"blockLoopback":self.start.remote}),
                        )
                        .await
                        .map_err(failed)?;
                    if let Some(refused) = refused.as_str() {
                        return Err(refused.to_owned());
                    }
                }
                // Awaited: a screenshot waits until the agent's pointer drawn on the page is out of the picture.
                self.activity(method, &params, session).await;
                let params = (!params.is_null()).then_some(params);
                self.debugger(method, params, session).await
            }
            _ => Err("Unknown relay step".into()),
        }
    }

    async fn debugger(
        &self,
        method: &str,
        params: Option<Value>,
        session: Option<&str>,
    ) -> Result<Value, String> {
        let mut call = json!({"wcId":self.start.wc,"method":method,"debugger":true});
        if let Some(params) = params {
            call["params"] = params;
        }
        if let Some(session) = session {
            call["sessionId"] = json!(session);
        }
        let submitted = {
            let state = self.state();
            if state.revoked || state.socket != Socket::Open || state.attachment.is_none() {
                return Err("Debugger is not attached to the target.".into());
            }
            self.driver.call("wc.cdp.send", call)
        };
        let answer = submitted.await.map_err(|error| error.message)?;
        Ok(answer.get("result").cloned().unwrap_or(answer))
    }
}

fn mouse_point(params: &Value) -> Option<Value> {
    let x = params["x"].as_f64().filter(|x| x.is_finite())?;
    let y = params["y"].as_f64().filter(|y| y.is_finite())?;
    Some(json!({"x":x,"y":y}))
}

/// A random RFC 4122 version 4 id, for the attachment's binding and the extension's instance.
fn uuid() -> Option<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Register before returning the future so stopping during dial is synchronous.
pub(super) fn register(
    driver: Arc<dyn Driver>,
    start: Start,
    report: Reporter,
) -> Result<impl Future<Output = Result<(), WireError>> + Send, WireError> {
    let instance =
        uuid().ok_or_else(|| WireError::new("failed", "Cannot create a Preview relay"))?;
    let (items, mut receive) = mpsc::unbounded_channel();
    let core_socket = NEXT_SOCKET.fetch_add(1, Ordering::Relaxed);
    let id = start.link;
    let wc = start.wc;
    let link = Arc::new(Link {
        instance: format!("momo-preview-{instance}"),
        start,
        driver: Arc::clone(&driver),
        report,
        core_socket,
        items,
        state: Mutex::new(State {
            socket: Socket::Opening,
            attachment: None,
            binding: None,
            sessions: Vec::new(),
            relay_detaching: false,
            disposed: false,
            revision: 0,
            revoked: false,
            url: String::new(),
            title: String::new(),
            latest: String::new(),
            last_published: None,
            pending: false,
        }),
    });
    {
        let mut links = links();
        links.by_link.insert(id, Arc::clone(&link));
        links.by_wc.insert(wc, id);
        links.by_socket.insert(core_socket, id);
    }
    Ok(async move {
        let target = if link.start.native {
            "momo:preview".to_owned()
        } else {
            let endpoint = link
                .rule(
                    "endpoint",
                    json!({"url":link.start.url,"token":link.start.token}),
                )
                .await;
            let Some(target) = endpoint.as_ref().ok().and_then(Value::as_str) else {
                end(id).await;
                return Err(WireError::new("invalid", "Invalid browser relay endpoint"));
            };
            target.to_owned()
        };
        if !link.live() || link.state().revoked {
            end(id).await;
            return Err(WireError::new("gone", "Preview is no longer shared"));
        }
        let opened = if link.start.remote {
            driver
            .core(
                "preview.pairedRelayOpen",
                json!({"socket":core_socket,"owner":link.start.owner,"tabId":link.start.tab_id}),
            )
            .await
        } else {
            driver
                .core(
                    "remotebytes.relayOpen",
                    json!({"socket":core_socket,"target":target,"tabId":link.start.tab_id}),
                )
                .await
                .map_err(|_| {
                    WireError::new("relay_unavailable", "The browser relay did not answer")
                })
        };
        if let Err(error) = opened {
            end(id).await;
            return Err(error);
        }
        // Take over can close a paired socket even before it opens. A local dial only registers
        // its socket on success, so a close while dialing must reach that newly registered socket.
        {
            let mut state = link.state();
            if state.socket == Socket::Closed {
                if !link.start.remote {
                    driver.core_push("remotebytes.relayClose", json!({"socket":core_socket}));
                }
                return Ok(());
            }
            state.socket = Socket::Open;
        }
        let hello = link
            .rule(
                "hello",
                json!({"instanceId":link.instance,"page":link.facts(),"attached":link.attached()}),
            )
            .await;
        match hello {
            Ok(hello) => link.send(&hello),
            Err(error) => {
                end(id).await;
                return Err(error);
            }
        }
        // Start draining only after hello. A worker waiting for the next frame must not keep
        // the sender alive once the link has been taken out of the table.
        let worker = Arc::downgrade(&link);
        driver.spawn(Box::pin(async move {
            while let Some(item) = receive.recv().await {
                let Some(link) = worker.upgrade().filter(|link| link.live()) else {
                    break;
                };
                link.handle(item).await;
            }
        }));
        Ok(())
    })
}

#[cfg(test)]
async fn start(driver: Arc<dyn Driver>, start: Start, report: Reporter) -> Result<(), WireError> {
    register(driver, start, report)?.await
}

fn close_socket(link: &Link) {
    let was = std::mem::replace(&mut link.state().socket, Socket::Closed);
    if was == Socket::Closed || (was == Socket::Opening && !link.start.remote) {
        return;
    }
    let method = if link.start.remote {
        "preview.pairedRelayClose"
    } else {
        "remotebytes.relayClose"
    };
    link.driver
        .core_push(method, json!({"socket":link.core_socket}));
}

/// The link ends: the debugger is let go, the socket closed. Nothing is reported.
pub(super) async fn end(id: u64) {
    let Some(link) = ({
        let mut links = links();
        let link = links.by_link.remove(&id);
        if let Some(link) = &link {
            if links.by_wc.get(&link.start.wc) == Some(&id) {
                links.by_wc.remove(&link.start.wc);
            }
            links.by_socket.remove(&link.core_socket);
        }
        link
    }) else {
        return;
    };
    close_socket(&link);
    link.dispose().await;
}

/// The table took the page back: the link ends.
pub(super) fn stop(driver: &Arc<dyn Driver>, id: u64) {
    if let Some(link) = links().by_link.get(&id) {
        link.state().revoked = true;
    }
    driver.spawn(Box::pin(end(id)));
}

/// The relay's socket ended; `lost`: the paired link dropped under it (the relay there may still run).
fn socket_ended(link: &Arc<Link>, lost: bool) {
    let id = link.start.link;
    let hold = lost && link.start.remote;
    link.state().socket = Socket::Closed;
    let report = Arc::clone(&link.report);
    link.driver.spawn(Box::pin(async move {
        end(id).await;
        report(id, Report::Ended { hold });
    }));
}

/// `remotebytes.relay {socket, kind, data?}` of the shell's connection.
pub(super) fn core_socket_event(data: &Value) {
    let Some(socket) = data["socket"].as_u64() else {
        return;
    };
    let found = {
        let links = links();
        links
            .by_socket
            .get(&socket)
            .and_then(|id| links.by_link.get(id))
            .cloned()
    };
    let Some(link) = found else {
        return;
    };
    match data["kind"].as_str() {
        Some("message") => {
            if let Some(frame) = data["data"].as_str() {
                link.queue(Item::Frame(frame.to_owned()));
            }
        }
        Some("close") => socket_ended(&link, data["lost"] == true),
        _ => {}
    }
}

/// Whether the shell's agent holds `wc`, so its debugger's events are the agent's.
pub(super) fn holds(wc: u64) -> bool {
    links().by_wc.contains_key(&wc)
}

/// A debugger event of a page the agent holds (`wc.cdp.message`): a frame the core prepared or a Target change, of
/// the attachment it belongs to. A local attachment's events go straight to the core and never come here.
pub(super) fn cdp_message(data: &Value) {
    let Some(link) = data["wcId"].as_u64().and_then(on_page) else {
        return;
    };
    let current = link.state().attachment;
    if current.is_none() || data["attachment"].as_u64() != current {
        return;
    }
    if let Some(frame) = data.get("relayFrame") {
        if !frame.is_null() {
            link.queue(Item::Post(frame.clone()));
        }
        return;
    }
    link.queue(Item::Event {
        method: data["method"].as_str().unwrap_or_default().to_owned(),
        params: data["params"].clone(),
        session: data["sessionId"].as_str().map(str::to_owned),
    });
}

/// The page went away or DevTools took it (`wc.cdp.detached`).
pub(super) fn cdp_detached(data: &Value) {
    let Some(link) = data["wcId"].as_u64().and_then(on_page) else {
        return;
    };
    {
        let mut state = link.state();
        let Some(current) = state.attachment else {
            return;
        };
        if data["attachment"]
            .as_u64()
            .is_some_and(|attachment| attachment != current)
        {
            return;
        }
        state.attachment = None;
        state.revision += 1;
    }
    link.queue(Item::Detached {
        reason: data["reason"]
            .as_str()
            .unwrap_or("target closed")
            .to_owned(),
        ours: false,
    });
}

pub(super) fn leaving(wc: u64) {
    if let Some(link) = on_page(wc) {
        link.state().revision += 1;
    }
}

/// The page's address and title as the table last saw them; `updated`: it navigated or retitled.
pub(super) fn page(wc: u64, url: &str, title: &str, updated: bool) {
    let Some(link) = on_page(wc) else {
        return;
    };
    {
        let mut state = link.state();
        if state.url != url {
            state.revision += 1;
        }
        url.clone_into(&mut state.url);
        title.clone_into(&mut state.title);
    }
    if updated {
        link.queue(Item::Updated);
    }
}

#[cfg(test)]
mod tests {
    use super::super::driver::{App, Job, Reply};
    use super::*;
    use std::future::Future;
    use std::pin::Pin;

    /// The core's rules answered from a script, the page's debugger recorded.
    #[derive(Default)]
    struct Fake {
        calls: Mutex<Vec<(String, Value)>>,
        pushes: Mutex<Vec<(String, Value)>>,
        rules: Mutex<Vec<(String, Value)>>,
        opens: Mutex<Vec<(String, Value)>>,
        early_frame: Option<String>,
        stop_during_attach: Option<u64>,
    }

    impl Fake {
        fn sent(&self) -> Vec<Value> {
            let pushes = self.pushes.lock().unwrap();
            pushes
                .iter()
                .filter(|(name, _)| {
                    matches!(
                        name.as_str(),
                        "remotebytes.relaySend" | "preview.pairedRelaySend"
                    )
                })
                .map(|(_, params)| serde_json::from_str(params["data"].as_str().unwrap()).unwrap())
                .collect()
        }
        fn rules(&self, op: &str) -> Vec<Value> {
            let rules = self.rules.lock().unwrap();
            rules
                .iter()
                .filter(|(name, _)| name == op)
                .map(|(_, params)| params.clone())
                .collect()
        }
    }

    impl Driver for Fake {
        fn call(&self, method: &str, params: Value) -> Reply {
            self.calls.lock().unwrap().push((method.to_owned(), params));
            let stop = self
                .stop_during_attach
                .filter(|_| method == "wc.cdp.attach");
            Box::pin(async move {
                if let Some(id) = stop {
                    end(id).await;
                }
                Ok(json!({"result":{"ok":true}}))
            })
        }
        fn ids(&self) -> (u64, u64) {
            (1, 2)
        }
        fn after(&self, _delay: Duration, _job: Job) {}
        fn spawn(&self, work: Pin<Box<dyn Future<Output = ()> + Send>>) {
            tokio::spawn(work);
        }
        fn push(&self, _owner: i64, _state: Value) {}
        fn core(&self, method: &'static str, params: Value) -> Reply {
            if matches!(method, "remotebytes.relayOpen" | "preview.pairedRelayOpen") {
                if let Some(data) = &self.early_frame {
                    core_socket_event(
                        &json!({"socket":params["socket"],"kind":"message","data":data}),
                    );
                }
                self.opens.lock().unwrap().push((method.to_owned(), params));
                return Box::pin(async { Ok(Value::Null) });
            }
            let op = params["op"].as_str().unwrap().to_owned();
            let params = params["params"].clone();
            self.rules
                .lock()
                .unwrap()
                .push((op.clone(), params.clone()));
            let answer = match op.as_str() {
                "endpoint" => json!("ws://127.0.0.1:9/ext?token=t"),
                "hello" => json!({"t":"hello","tabs":[params["page"]]}),
                "rpc" => {
                    let frame: Value =
                        serde_json::from_str(params["frame"].as_str().unwrap()).unwrap();
                    match frame["op"].as_str() {
                        Some("attach") => json!({"id":frame["id"],"run":"attach"}),
                        Some("send") => {
                            json!({"id":frame["id"],"run":"send","method":frame["method"],"params":frame["params"]})
                        }
                        _ => json!({"post":{"t":"pong"}}),
                    }
                }
                "answer" => json!({"t":"rpcResult","id":params["id"],"result":params["result"]}),
                "detached" => json!({"t":"detached","reason":params["reason"]}),
                "event" => {
                    json!({"sessions":["S1"],"post":{"t":"cdpEvent","method":params["method"]}})
                }
                _ => Value::Null,
            };
            Box::pin(async move { Ok(answer) })
        }
        fn core_push(&self, method: &'static str, params: Value) {
            self.pushes
                .lock()
                .unwrap()
                .push((method.to_owned(), params));
        }
        fn now(&self) -> f64 {
            0.0
        }
        fn app(&self, _renderer: u64) -> Option<App> {
            None
        }
        fn current(&self, _app: &App) -> bool {
            true
        }
        fn host_scale(&self) -> Reply {
            Box::pin(async { Ok(json!(1.0)) })
        }
        fn browser(&self) -> Result<(), WireError> {
            Ok(())
        }
    }

    fn begin(link: u64, wc: u64, remote: bool) -> Start {
        Start {
            link,
            owner: 5,
            wc,
            tab_id: "tab".into(),
            url: "http://127.0.0.1:9".into(),
            token: "t".into(),
            page_url: "https://example.com/".into(),
            title: "Example".into(),
            persistent_profile: false,
            remote,
            native: false,
        }
    }

    async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    type Reports = Arc<Mutex<Vec<(u64, Report)>>>;

    fn reporter() -> (Reporter, Reports) {
        let heard = Arc::new(Mutex::new(Vec::new()));
        let into = Arc::clone(&heard);
        (
            Arc::new(move |link, report| into.lock().unwrap().push((link, report))),
            heard,
        )
    }

    #[tokio::test]
    async fn takeover_during_debugger_attach_detaches_the_late_session() {
        let id = 89130;
        let fake = Arc::new(Fake {
            stop_during_attach: Some(id),
            ..Default::default()
        });
        let (report, _) = reporter();
        start(fake.clone(), begin(id, 77639, false), report)
            .await
            .unwrap();
        let shared = link(id).unwrap();
        assert!(shared.run(&json!({"run":"attach"})).await.is_err());
        assert!(!shared.attached());
        assert_eq!(fake.rules("unbind").len(), 1);
        assert_eq!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(name, _)| name == "wc.cdp.detach")
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn native_actions_require_the_live_page_grant_even_during_connection() {
        let fake = Arc::new(Fake::default());
        let driver: Arc<dyn Driver> = fake.clone();
        let (report, _) = reporter();
        let mut request = begin(89122, 77632, false);
        request.native = true;
        let pending = register(driver.clone(), request.clone(), report.clone()).unwrap();
        stop(&driver, request.link);
        assert!(pending.await.is_err());
        assert!(fake.opens.lock().unwrap().is_empty());
        request.link += 1;
        start(driver.clone(), request.clone(), report)
            .await
            .unwrap();
        let open = fake.opens.lock().unwrap()[0].1.clone();
        assert_eq!(open["target"], "momo:preview");
        assert_eq!(open["tabId"], "tab");
        let shared = link(request.link).unwrap();
        let mut step =
            json!({"grant":"expired","params":{"action":"navigate","url":"https://example.org/"}});
        assert!(shared.preview(&step, 0).await.is_err());
        assert!(fake.calls.lock().unwrap().is_empty());
        step["grant"] = json!(shared.instance);
        shared.preview(&step, 0).await.unwrap();
        leaving(request.wc);
        assert!(shared.preview(&step, 0).await.is_err());
        stop(&driver, request.link);
        assert!(shared.preview(&step, 1).await.is_err());
        assert_eq!(fake.calls.lock().unwrap().len(), 1);
        end(request.link).await;
    }

    #[tokio::test]
    async fn vault_grants_end_on_navigation_detach_and_takeover() {
        let wc = 98762;
        let id = 88952;
        let driver: Arc<dyn Driver> = Arc::new(Fake::default());
        let (report, _) = reporter();
        start(driver.clone(), begin(id, wc, false), report)
            .await
            .unwrap();
        let link = link(id).unwrap();
        super::super::owned::own(wc);
        super::super::owned::hold(wc, true);
        link.run(&json!({"run":"attach"})).await.unwrap();
        let grant = || {
            let state = link.state();
            VaultGrant {
                link: link.clone(),
                app: App {
                    win: 7,
                    identity: crate::registry::Identity {
                        win: Some(7),
                        wc: 5,
                        generation: 1,
                    },
                },
                binding: Some(state.binding.clone().unwrap()),
                revision: state.revision,
            }
        };
        let first = grant();
        assert!(first.current());
        let common = VaultGrant {
            binding: None,
            ..grant()
        };
        assert!(common.current());
        let refused = link
            .vault(
                &json!({"run":"vaultFill","grant":"wrong"}),
                None,
                first.revision,
            )
            .await;
        assert_eq!(
            refused,
            json!({"success":false,"code":"vault_grant_changed"})
        );
        leaving(wc);
        assert!(!first.current());
        assert!(!common.current());
        let common = VaultGrant {
            binding: None,
            ..grant()
        };
        let second = grant();
        assert!(second.current());
        cdp_detached(&json!({"wcId":wc,"reason":"test"}));
        assert!(second.with_access(|| panic!("revoked")).is_none());
        assert!(!common.current());
        settle().await;
        link.run(&json!({"run":"attach"})).await.unwrap();
        let third = grant();
        assert!(third.current());
        assert!(!second.current());
        stop(&driver, id);
        assert!(!third.current());
        super::super::owned::forget(wc);
        end(id).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_local_page_says_hello_on_the_cores_socket_and_binds_its_debugger_to_it() {
        let fake = Arc::new(Fake::default());
        let (report, heard) = reporter();
        start(
            Arc::clone(&fake) as Arc<dyn Driver>,
            begin(901, 7001, false),
            report,
        )
        .await
        .unwrap();
        let sent = fake.sent();
        assert_eq!(sent[0]["t"], "hello");
        assert_eq!(sent[0]["tabs"][0]["url"], "https://example.com/");
        let socket = fake.pushes.lock().unwrap()[0].1["socket"].as_u64().unwrap();
        assert!(socket >= FIRST_SOCKET);

        core_socket_event(
            &json!({"socket":socket,"kind":"message","data":r#"{"t":"rpc","id":3,"op":"attach"}"#}),
        );
        settle().await;
        let bind = &fake.rules("bind")[0];
        assert_eq!(bind["socket"], socket);
        assert_eq!(bind["tab"], 7001);
        let attach = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == "wc.cdp.attach")
            .cloned()
            .unwrap()
            .1;
        assert_eq!(attach["localRelay"], bind["binding"]);
        assert_eq!(attach["wcId"], 7001);
        assert_eq!(fake.sent().last().unwrap()["t"], "rpcResult");
        tokio::time::sleep(ACTIVITY * 2).await;
        assert!(heard.lock().unwrap().iter().any(|(link, report)| {
            *link == 901
                && *report
                    == Report::Activity {
                        attached: true,
                        last_action: "attach".into(),
                    }
        }));

        // The relay ends the socket: the debugger is let go and the table hears the end.
        core_socket_event(&json!({"socket":socket,"kind":"close"}));
        settle().await;
        assert_eq!(fake.rules("unbind").len(), 1);
        assert!(
            fake.calls
                .lock()
                .unwrap()
                .iter()
                .any(|(name, _)| name == "wc.cdp.detach")
        );
        assert!(
            heard
                .lock()
                .unwrap()
                .contains(&(901, Report::Ended { hold: false }))
        );
        assert!(!holds(7001));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_host_tabs_relay_crosses_the_cores_link_and_a_dropped_link_holds_the_page() {
        let fake = Arc::new(Fake::default());
        let (report, heard) = reporter();
        start(
            Arc::clone(&fake) as Arc<dyn Driver>,
            begin(902, 7002, true),
            report,
        )
        .await
        .unwrap();
        let socket = fake.pushes.lock().unwrap()[0].1["socket"].as_u64().unwrap();
        assert_eq!(
            fake.opens.lock().unwrap()[0],
            (
                "preview.pairedRelayOpen".to_owned(),
                json!({"socket":socket,"owner":5,"tabId":"tab"})
            )
        );
        assert_eq!(fake.pushes.lock().unwrap()[0].0, "preview.pairedRelaySend");
        assert_eq!(fake.sent()[0]["t"], "hello");

        core_socket_event(
            &json!({"socket":socket,"kind":"message","data":r#"{"t":"rpc","id":1,"op":"attach"}"#}),
        );
        settle().await;
        // No local relay: nothing is bound, the attachment is tagged for the prepared frames.
        assert!(fake.rules("bind").is_empty());
        let attachment = fake
            .calls
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == "wc.cdp.attach")
            .unwrap()
            .1["previewRelay"]
            .as_u64()
            .unwrap();
        // A Target change keeps the checkpoint here; another attachment's event is not this one's.
        cdp_message(
            &json!({"wcId":7002,"attachment":attachment,"method":"Target.attachedToTarget","params":{}}),
        );
        cdp_message(&json!({"wcId":7002,"attachment":attachment + 99,"relayFrame":{"t":"late"}}));
        cdp_message(&json!({"wcId":7002,"attachment":attachment,"relayFrame":{"t":"cdpEvent"}}));
        settle().await;
        let sent = fake.sent();
        assert_eq!(sent[sent.len() - 2]["method"], "Target.attachedToTarget");
        assert_eq!(sent[sent.len() - 1], json!({"t":"cdpEvent"}));
        assert!(sent.iter().all(|frame| frame["t"] != "late"));

        core_socket_event(&json!({"socket":socket,"kind":"close","lost":true}));
        settle().await;
        assert!(
            heard
                .lock()
                .unwrap()
                .contains(&(902, Report::Ended { hold: true }))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_paired_frame_before_open_waits_for_hello_and_take_over_closes_once() {
        let fake = Arc::new(Fake {
            early_frame: Some(r#"{"t":"ping"}"#.into()),
            ..Default::default()
        });
        let (report, _) = reporter();
        start(
            Arc::clone(&fake) as Arc<dyn Driver>,
            begin(905, 7005, true),
            report,
        )
        .await
        .unwrap();
        settle().await;
        let sent = fake.sent();
        assert_eq!(sent[0]["t"], "hello");
        assert_eq!(sent[1]["t"], "pong");
        let held = Arc::downgrade(&link(905).unwrap());
        end(905).await;
        end(905).await;
        settle().await;
        assert!(held.upgrade().is_none());
        assert_eq!(
            fake.pushes
                .lock()
                .unwrap()
                .iter()
                .filter(|(method, _)| method == "preview.pairedRelayClose")
                .count(),
            1
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_refused_endpoint_or_relay_leaves_nothing_behind() {
        struct Refusing(Fake);
        impl Driver for Refusing {
            fn call(&self, method: &str, params: Value) -> Reply {
                self.0.call(method, params)
            }
            fn ids(&self) -> (u64, u64) {
                (1, 2)
            }
            fn after(&self, _delay: Duration, _job: Job) {}
            fn spawn(&self, work: Pin<Box<dyn Future<Output = ()> + Send>>) {
                tokio::spawn(work);
            }
            fn push(&self, _owner: i64, _state: Value) {}
            fn core(&self, method: &'static str, params: Value) -> Reply {
                if method == "preview.pairedRelayOpen" {
                    return Box::pin(async { Err(WireError::new("unavailable", "no link")) });
                }
                if params["op"] == "endpoint" && params["params"]["token"] == "bad" {
                    return Box::pin(async { Ok(Value::Null) });
                }
                self.0.core(method, params)
            }
            fn core_push(&self, method: &'static str, params: Value) {
                self.0.core_push(method, params);
            }
            fn now(&self) -> f64 {
                0.0
            }
            fn app(&self, _renderer: u64) -> Option<App> {
                None
            }
            fn current(&self, _app: &App) -> bool {
                true
            }
            fn host_scale(&self) -> Reply {
                Box::pin(async { Ok(json!(1.0)) })
            }
            fn browser(&self) -> Result<(), WireError> {
                Ok(())
            }
        }
        let fake = Arc::new(Refusing(Fake::default()));
        let (report, _) = reporter();
        let mut bad = begin(903, 7003, false);
        bad.token = "bad".into();
        let error = start(
            Arc::clone(&fake) as Arc<dyn Driver>,
            bad,
            Arc::clone(&report),
        )
        .await
        .unwrap_err();
        assert_eq!(error.message, "Invalid browser relay endpoint");
        let error = start(
            Arc::clone(&fake) as Arc<dyn Driver>,
            begin(904, 7004, true),
            report,
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, "unavailable");
        assert!(!holds(7003) && !holds(7004));
        assert!(link(904).is_none());
        // The link that never opened is told to close all the same: the core may have dialled it.
        assert_eq!(
            fake.0.pushes.lock().unwrap()[0].0,
            "preview.pairedRelayClose"
        );
    }
}
