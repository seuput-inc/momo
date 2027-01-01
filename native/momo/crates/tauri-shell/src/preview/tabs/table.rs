//! The tab table itself: each owner's tabs, the shown one, their pages and what each page last said. Every function
//! here runs on the table's actor (`mod.rs`), one at a time, as main's single-threaded `host.ts` did; what waits (a
//! page tool, a capture, the agent's relay) runs beside it and comes back as a new slice of work.

use super::driver::{App, Driver};
use super::layout::{Bounds, Layout, Size, js_round};
use super::{memory, owned};
use crate::wire::WireError;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// Console problems reach the panel at most this often.
const PROBLEMS_MS: u64 = 250;
/// A server's sign-in waits this long for the person (the shell's own wait); then it is cancelled.
const AUTH_PROMPT: Duration = Duration::from_secs(300);
/// Tabs a page may open itself within `PAGE_OPENS_WINDOW_MS`; more in that time are refused (a popup storm).
const PAGE_OPENS_PER_WINDOW: usize = 4;
const PAGE_OPENS_WINDOW_MS: f64 = 2000.0;
/// Longest console message kept per problem, in UTF-16 code units.
const PROBLEM_TEXT_MAX: usize = 2000;
/// A `data-choice` click or an offered link counts only after a real release on that page this recently (C143).
pub(super) const GESTURE_WINDOW_MS: f64 = 1000.0;
/// A dev server's address that refused or dropped the load is tried again until it answers, only while it shows.
const RETRY_DELAYS_MS: [u64; 5] = [1000, 1000, 2000, 3000, 5000];
const RETRY_MAX_ATTEMPTS: u32 = 120;
/// Chromium's net errors a reload can fix: refused, name not resolved, timed out, reset, closed, empty response,
/// network changed, failed, unreachable. Certificate, blocked and HTTP errors are not retried.
const RETRYABLE_LOAD_ERRORS: [i64; 12] = [
    -102, -105, -137, -7, -118, -100, -101, -103, -324, -21, -104, -109,
];
/// A main-frame load still not committed after this long says so (`PREVIEW_LOAD_STALL_MS`).
const LOAD_STALL: Duration = Duration::from_secs(5);
pub(super) const TAB_LIMIT: usize = 10;
const PROBLEM_LIMIT: usize = 50;
/// The widest or tallest an offscreen page's window is made, in DIPs.
const MAX_STREAM_DIP: f64 = 4096.0;
/// CSS width below which a viewer is a phone.
const PHONE_MAX_CSS_WIDTH: f64 = 600.0;
/// Events the shell only reports for a page that asks for them.
const WATCHED: [&str; 3] = ["console-message", "input-event", "will-frame-navigate"];
/// The visual session's only route out: a proxy at loopback port 1, loopback included, with no DIRECT fallback.
fn visual_no_route() -> Value {
    json!({"mode":"fixed_servers","proxyRules":"http://127.0.0.1:1","proxyBypassRules":"<-loopback>"})
}
/// Runs in the page's own world at each document's start: counts the `AudioContext`s it makes.
const WEB_AUDIO_WRAPPER: &str = r#"(() => {
	if (globalThis.__momoWebAudio) return;
	const made = [];
	for (const name of ["AudioContext", "webkitAudioContext"]) {
		const Base = globalThis[name];
		if (typeof Base !== "function") continue;
		const Counted = function (...args) {
			const context = new Base(...args);
			made.push(new WeakRef(context));
			return context;
		};
		Counted.prototype = Base.prototype;
		globalThis[name] = Counted;
	}
	Object.defineProperty(globalThis, "__momoWebAudio", {
		value: () => made.some(ref => ref.deref()?.state === "running"),
	});
})();"#;
pub(super) const WEB_AUDIO_PROBE: &str =
    "typeof globalThis.__momoWebAudio === 'function' ? globalThis.__momoWebAudio() : null";

/// A page's session: the window's web one (or a persistent profile's), or its network-less visual one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Web,
    Visual,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Visual => "visual",
        }
    }
    pub(super) fn parse(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "web" => Some(Self::Web),
            "visual" => Some(Self::Visual),
            _ => None,
        }
    }
}

/// What one tab's page reports (`PreviewPageState`); the strip's fields come from the window.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PageState {
    pub(super) url: String,
    pub(super) title: String,
    pub(super) loading: bool,
    pub(super) can_go_back: bool,
    pub(super) can_go_forward: bool,
    pub(super) error: Option<String>,
    pub(super) retrying: bool,
    pub(super) color_scheme: String,
    pub(super) hover_url: String,
    pub(super) crashed: bool,
    pub(super) agent: Option<Value>,
    pub(super) auth: Option<Value>,
    pub(super) zoom: f64,
    pub(super) viewport: String,
    pub(super) problems: Vec<Value>,
    pub(super) notice: Option<Value>,
    pub(super) visual: Option<Value>,
    pub(super) session: Kind,
    pub(super) devtools: bool,
    pub(super) profile: Option<Value>,
}

impl PageState {
    fn empty(session: Kind, profile: Option<Value>) -> Self {
        Self {
            url: String::new(),
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            error: None,
            retrying: false,
            color_scheme: "system".into(),
            hover_url: String::new(),
            crashed: false,
            agent: None,
            auth: None,
            zoom: 1.0,
            viewport: "fill".into(),
            problems: Vec::new(),
            notice: None,
            visual: None,
            session,
            devtools: false,
            profile,
        }
    }
    fn notice_kind(&self) -> Option<&str> {
        self.notice.as_ref()?.get("kind")?.as_str()
    }
}

/// `EMPTY_PREVIEW`: what a disposed Preview answers.
pub(super) fn empty_preview() -> Value {
    let mut state = serde_json::to_value(PageState::empty(Kind::Web, None)).expect("state");
    state["tabs"] = json!([]);
    state["activeTab"] = json!("");
    state
}

/// What the shell last said of a page (`wc.state`), as the shim's `WebContents` mirrored it.
#[derive(Clone, Debug)]
pub(super) struct Mirror {
    pub(super) url: String,
    pub(super) title: String,
    pub(super) loading: bool,
    pub(super) can_go_back: bool,
    pub(super) can_go_forward: bool,
    pub(super) zoom: f64,
    pub(super) crashed: bool,
    pub(super) devtools: bool,
}

impl Default for Mirror {
    fn default() -> Self {
        Self {
            url: String::new(),
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            zoom: 1.0,
            crashed: false,
            devtools: false,
        }
    }
}

impl Mirror {
    pub(super) fn apply(&mut self, state: &Value) {
        let text = |key: &str, into: &mut String| {
            if let Some(value) = state[key].as_str() {
                value.clone_into(into);
            }
        };
        text("url", &mut self.url);
        text("title", &mut self.title);
        let flag = |key: &str, into: &mut bool| {
            if let Some(value) = state[key].as_bool() {
                *into = value;
            }
        };
        flag("loading", &mut self.loading);
        flag("canGoBack", &mut self.can_go_back);
        flag("canGoForward", &mut self.can_go_forward);
        flag("crashed", &mut self.crashed);
        flag("devtoolsOpened", &mut self.devtools);
        if let Some(zoom) = state["zoomFactor"].as_f64() {
            self.zoom = zoom;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Surface {
    /// A view in the owner's app window.
    View { view: u64 },
    /// A paired viewer's offscreen window, its content size in DIPs.
    Offscreen { win: u64, size: (u64, u64) },
}

#[derive(Clone, Debug)]
pub(super) struct Visual {
    pub(super) id: String,
    pub(super) version: u64,
    pub(super) view: Value,
}

struct Retry {
    url: String,
    attempts: u32,
    token: u64,
}

struct Auth {
    id: u64,
    answer: crate::native_sink::Answer,
}

struct Dock {
    view: u64,
    wc: u64,
}

/// One tab: its own sandboxed page in the window's web or visual session (or a persistent profile's).
pub(super) struct Page {
    pub(super) id: String,
    /// The page's contents id; None once Memory Saver freed it.
    pub(super) wc: Option<u64>,
    pub(super) surface: Option<Surface>,
    pub(super) kind: Kind,
    pub(super) partition: String,
    /// `PreviewProfileRef` (`{id, name}`) of the persistent profile the page lives in.
    pub(super) profile: Option<Value>,
    pub(super) state: PageState,
    /// Zoom factor last given to the page (user zoom × frame fit).
    factor: f64,
    pub(super) visual: Option<Visual>,
    /// When the person last released a mouse button or key on this page (epoch ms; the C143 gesture).
    pub(super) last_input: f64,
    /// A viewer's stream of this page is open, and whether it was last told it is seen.
    stream: Option<bool>,
    retry: Option<Retry>,
    pub(super) find: Option<(String, i64)>,
    hovering: bool,
    auth: Option<Auth>,
    /// Memory Saver freed the page while hidden: the address a new page of the same id loads when shown.
    pub(super) freed: Option<String>,
    background_activity: bool,
    devtools: Option<Dock>,
    stall: u64,
    problems_pending: bool,
    last_title: Option<String>,
    web_audio: bool,
}

/// The agent driving one of the owner's pages through its relay (`agent.rs`), and which page.
pub(super) struct AgentLink {
    pub(super) link: u64,
    pub(super) page: String,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Placed {
    pub(super) bounds: Bounds,
    pub(super) visible: bool,
    pub(super) dpr: f64,
}

/// A window's two in-memory sessions, shared by its tabs and by every Preview of the window.
#[derive(Clone)]
pub(super) struct Sessions {
    pub(super) web: String,
    pub(super) visual: String,
    /// Set once the visual session's proxy is in place (or failed to be); no visual loads before.
    pub(super) ready: tokio::sync::watch::Receiver<Option<Result<(), String>>>,
}

/// One owner's Preview: an app window's (positive: its renderer's contents id) or a paired viewer's (negative).
pub(super) struct Host {
    pub(super) owner: i64,
    pub(super) app: Option<App>,
    pub(super) sessions: Sessions,
    pub(super) pages: Vec<Page>,
    pub(super) active: String,
    pub(super) agent: Option<AgentLink>,
    pub(super) redial: Option<String>,
    page_opens: Vec<f64>,
    pub(super) layout: Option<Placed>,
    /// Whether the owner's shown Momo tab runs on a paired host, as the core last said with a command.
    pub(super) remote: bool,
}

impl Host {
    pub(super) fn page(&self, id: &str) -> Option<&Page> {
        self.pages.iter().find(|page| page.id == id)
    }
    fn page_mut(&mut self, id: &str) -> Option<&mut Page> {
        self.pages.iter_mut().find(|page| page.id == id)
    }
    pub(super) fn active(&self) -> &Page {
        self.page(&self.active)
            .expect("a Preview always shows a tab")
    }
    pub(super) fn shown_now(&self, page: &str) -> bool {
        self.active == page && self.layout.is_some_and(|layout| layout.visible)
    }
    fn viewer(&self) -> bool {
        self.app.is_none()
    }
}

/// Memory Saver's state: the policy, the opaque checkpoint and the changes since, and which tab each id is.
pub(super) struct Saver {
    enabled: bool,
    idle_ms: i64,
    state: Value,
    changes: Vec<Value>,
    pub(super) handles: HashMap<String, (i64, bool)>,
    timer: u64,
}

impl Default for Saver {
    fn default() -> Self {
        // Until the prefs are read (`saver_prefs`): on, after four hours hidden.
        Self {
            enabled: true,
            idle_ms: 4 * 3_600_000,
            state: Value::Null,
            changes: Vec::new(),
            handles: HashMap::new(),
            timer: 0,
        }
    }
}

pub(super) struct Tabs {
    pub(super) driver: Arc<dyn Driver>,
    pub(super) hosts: HashMap<i64, Host>,
    sessions: HashMap<String, Sessions>,
    profile_sessions: HashSet<String>,
    /// Each page's contents → its owner and tab.
    pub(super) by_wc: HashMap<u64, (i64, String)>,
    /// Each docked DevTools view's contents → the owner and tab it inspects.
    docks: HashMap<u64, (i64, String)>,
    pub(super) mirrors: HashMap<u64, Mirror>,
    win_sizes: HashMap<u64, [f64; 2]>,
    next_token: u64,
    next_link: u64,
    permits: HashMap<i64, (u64, String, String, bool)>,
    auth_prompts: u64,
    pub(super) host_scale: f64,
    pub(super) saver: Saver,
}

/// The address a web page may show: http(s) only, without a user name or password (`previewUrl`).
pub(super) fn preview_url(value: &str) -> Option<String> {
    let url = url::Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none())
    .then(|| url.as_str().to_owned())
}

/// `isLoopbackUrl`: `localhost`, `*.localhost`, 127.0.0.0/8, `::1` and the wildcard binds.
pub(super) fn loopback_url(value: &str) -> bool {
    let Ok(url) = url::Url::parse(value) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.strip_suffix('.').unwrap_or(host);
    host == "localhost"
        || host.ends_with(".localhost")
        || host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.octets()[0] == 127)
        || host == "::1"
        || host == "0.0.0.0"
        || host == "::"
}

/// A host a developer runs themselves: this computer, or a dev-only name.
fn dev_server_url(value: &str) -> bool {
    loopback_url(value)
        || url::Url::parse(value)
            .ok()
            .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|host| {
                [".local", ".test", ".internal", ".lan"]
                    .iter()
                    .any(|tld| host.ends_with(tld))
            })
}

/// Where a visual's page may go (the core's `visualNavigation.destination`): its own versions, or an empty document
/// (`Some(None)`); None for anywhere else.
pub(super) fn visual_destination(shown: Option<&str>, address: &str) -> Option<Option<u64>> {
    let url = url::Url::parse(address).ok()?;
    if url.scheme() == "about" && matches!(url.path(), "blank" | "srcdoc") {
        return Some(None);
    }
    if url.scheme() != "omp-visual" {
        return None;
    }
    let (version, id) = url.host_str()?.strip_prefix('v')?.split_once('-')?;
    let valid = id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit()) || !valid {
        return None;
    }
    (Some(id) == shown).then(|| version.parse().ok())
}

/// `clampPreviewZoom`: 0.5 to 2, on 10 % steps.
pub(super) fn clamp_zoom(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    js_round(value.clamp(0.5, 2.0) * 10.0) / 10.0
}

/// `PREVIEW_VIEWPORTS`: the responsive frames, CSS px; `fill` is the whole panel.
pub(super) fn viewport(name: &str) -> Option<Option<Size>> {
    let size = |width, height| Some(Some(Size { width, height }));
    match name {
        "fill" => Some(None),
        "phone" => size(390.0, 844.0),
        "tablet" => size(768.0, 1024.0),
        "laptop" => size(1366.0, 768.0),
        _ => None,
    }
}

/// The profile for a viewer's surface `css_width` wide on a screen of `ratio`: at most 12 fps, a phone at 2× pixels
/// at most, a tablet at 1.5×.
fn stream_profile(css_width: f64, ratio: f64) -> (u64, f64) {
    let cap = if css_width < PHONE_MAX_CSS_WIDTH {
        2.0
    } else {
        1.5
    };
    let ratio = if ratio.is_finite() && ratio > 0.0 {
        ratio
    } else {
        1.0
    };
    (12, ratio.min(cap))
}

fn default_stream_geometry() -> Value {
    json!({"rect":{"x":0,"y":0,"width":390,"height":844},"pixelWidth":780,"maxFps":12,
        "surface":{"width":390,"height":844,"scale":1}})
}

/// A string cut to `max` UTF-16 code units, as JavaScript's `slice` cut it (never inside a character).
fn utf16_prefix(text: &str, max: usize) -> String {
    let mut units = 0;
    let mut end = text.len();
    for (at, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max {
            end = at;
            break;
        }
    }
    text[..end].to_owned()
}

impl Tabs {
    pub(super) fn new(driver: Arc<dyn Driver>) -> Self {
        Self {
            driver,
            hosts: HashMap::new(),
            sessions: HashMap::new(),
            profile_sessions: HashSet::new(),
            by_wc: HashMap::new(),
            docks: HashMap::new(),
            mirrors: HashMap::new(),
            win_sizes: HashMap::new(),
            next_token: 0,
            next_link: 0,
            permits: HashMap::new(),
            auth_prompts: 0,
            host_scale: 1.0,
            saver: Saver::default(),
        }
    }

    fn token(&mut self) -> u64 {
        self.next_token += 1;
        self.next_token
    }

    pub(super) fn mirror(&self, wc: Option<u64>) -> Mirror {
        wc.and_then(|wc| self.mirrors.get(&wc))
            .cloned()
            .unwrap_or_default()
    }

    // --- publishing ---

    pub(super) fn window_state(&self, owner: i64) -> Value {
        let Some(host) = self.hosts.get(&owner) else {
            return empty_preview();
        };
        let mut state = serde_json::to_value(&host.active().state).expect("state");
        let tabs: Vec<Value> = host
            .pages
            .iter()
            .map(|page| {
                let label = page.state.visual.as_ref().and_then(|visual| visual["label"].as_str());
                let title = if page.state.title.is_empty() {
                    label.unwrap_or_default()
                } else {
                    &page.state.title
                };
                let mut tab = json!({"id":page.id,"title":title,"url":page.state.url,"loading":page.state.loading});
                if let Some(visual) = &page.visual {
                    tab["visual"] = json!(visual.id);
                }
                if let Some(name) = page.profile.as_ref().and_then(|profile| profile.get("name")) {
                    tab["profile"] = name.clone();
                }
                tab
            })
            .collect();
        state["tabs"] = json!(tabs);
        state["activeTab"] = json!(host.active);
        state
    }

    pub(super) fn send(&self, owner: i64) {
        if self.hosts.contains_key(&owner) {
            self.driver.push(owner, self.window_state(owner));
        }
    }

    fn visual_view(page: &Page) -> Option<Value> {
        let visual = page.visual.as_ref()?;
        let mut view = visual.view.clone();
        view["version"] = json!(visual.version);
        Some(view)
    }

    /// The page's state read again from what the shell last said, `patch` on top, and the window told.
    pub(super) fn publish(&mut self, owner: i64, page: &str, patch: impl FnOnce(&mut PageState)) {
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        let Some(page) = host.page_mut(page) else {
            return;
        };
        let Some(wc) = page.wc else {
            return;
        };
        let mirror = self.mirrors.get(&wc).cloned().unwrap_or_default();
        if !mirror.url.is_empty() {
            page.state.url = mirror.url;
        }
        page.state.title = mirror.title;
        page.state.loading = mirror.loading;
        page.state.can_go_back = mirror.can_go_back;
        page.state.can_go_forward = mirror.can_go_forward;
        page.state.visual = Self::visual_view(page);
        patch(&mut page.state);
        self.send(owner);
    }

    fn set_state(&mut self, owner: i64, page: &str, patch: impl FnOnce(&mut PageState)) {
        if let Some(page) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        {
            patch(&mut page.state);
        }
    }

    // --- placing ---

    fn apply_zoom(&mut self, owner: i64, page: &str, factor: f64) {
        let Some(page) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        let Some(wc) = page.wc else {
            return;
        };
        let shown = self.mirrors.get(&wc).map_or(1.0, |mirror| mirror.zoom);
        if factor != page.factor || shown != factor {
            page.factor = factor;
            if let Some(mirror) = self.mirrors.get_mut(&wc) {
                mirror.zoom = factor;
            }
            self.driver.post(
                "wc.op",
                json!({"wcId":wc,"op":"setZoomFactor","args":{"factor":factor}}),
            );
        }
    }

    fn view_op(&self, view: u64, op: &str, args: Value) {
        self.driver
            .post("view.op", json!({"viewId":view,"op":op,"args":args}));
    }

    fn stream_visible(&mut self, owner: i64, page: &str, visible: bool) {
        let Some(page) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        if let (Some(shown), Some(wc)) = (page.stream.as_mut(), page.wc)
            && *shown != visible
        {
            *shown = visible;
            self.driver.post(
                "wc.op",
                json!({"wcId":wc,"op":"streamVisible","args":{"visible":visible}}),
            );
        }
    }

    fn stream_op(&self, page: &Page, op: &str) {
        if let (Some(_), Some(wc)) = (page.stream, page.wc) {
            self.driver
                .post("wc.op", json!({"wcId":wc,"op":op,"args":{}}));
        }
    }

    /// Size the shown page to the panel and its frame, zoom it, and hide every other tab.
    pub(super) fn place(&mut self, owner: i64) {
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        if host.active().freed.is_some() && host.layout.is_some_and(|layout| layout.visible) {
            let active = host.active.clone();
            self.wake(owner, &active);
        }
        self.report_shown(owner);
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let Some(layout) = host.layout else {
            return;
        };
        let active = host.active();
        let placement = Layout {
            bounds: layout.bounds,
            visible: layout.visible,
            frame: viewport(&active.state.viewport).flatten(),
            zoom: active.state.zoom,
            window: host
                .app
                .and_then(|app| self.win_sizes.get(&app.win).copied()),
            docked: active.devtools.is_some(),
        }
        .place();
        let active_id = active.id.clone();
        if host.viewer() {
            self.place_streamed(owner, layout, placement.page, placement.factor);
            return;
        }
        for page in host.pages.iter().filter(|page| page.id != active_id) {
            if let Some(Surface::View { view }) = page.surface {
                self.view_op(view, "setVisible", json!({"visible":false}));
            }
            if let Some(dock) = &page.devtools {
                self.view_op(dock.view, "setVisible", json!({"visible":false}));
            }
        }
        let page = host.active();
        let Some(Surface::View { view }) = page.surface else {
            return;
        };
        if let (Some(dock), Some(placed)) = (&page.devtools, placement.dock) {
            if let Some(bounds) = placed.bounds {
                self.view_op(dock.view, "setBounds", json!({"bounds":bounds}));
            }
            self.view_op(
                dock.view,
                "setVisible",
                json!({"visible":placed.visible && !page.state.crashed}),
            );
        }
        if let Some(bounds) = placement.page.bounds {
            self.view_op(view, "setBounds", json!({"bounds":bounds}));
        }
        self.view_op(
            view,
            "setVisible",
            json!({"visible":placement.page.visible}),
        );
        self.apply_zoom(owner, &active_id, placement.factor);
    }

    /// A web viewer's shown page: its offscreen window is the frame's size times `dpr / screen scale` and zoomed by the
    /// same, so a frame pixel is a phone pixel whatever the host screen's density is.
    fn place_streamed(
        &mut self,
        owner: i64,
        layout: Placed,
        surface: super::layout::Surface,
        zoom: f64,
    ) {
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let active = host.active.clone();
        let others: Vec<String> = host
            .pages
            .iter()
            .filter(|page| page.id != active)
            .map(|page| page.id.clone())
            .collect();
        for other in others {
            self.stream_visible(owner, &other, false);
        }
        let host = &self.hosts[&owner];
        let page = host.active();
        let (Some(_), Some(Surface::Offscreen { win, size }), Some(wc)) =
            (page.stream, page.surface, page.wc)
        else {
            return;
        };
        let Some(bounds) = surface.bounds else {
            self.stream_visible(owner, &active, false);
            return;
        };
        let (max_fps, dpr) = stream_profile(bounds.width, layout.dpr);
        let scale = dpr / self.host_scale.max(0.5);
        let width = js_round(bounds.width * scale).clamp(1.0, MAX_STREAM_DIP) as u64;
        let height = js_round(bounds.height * scale).clamp(1.0, MAX_STREAM_DIP) as u64;
        if size != (width, height) {
            self.driver.post(
                "win.op",
                json!({"winId":win,"op":"setContentSize","args":{"width":width,"height":height}}),
            );
            if let Some(page) = self
                .hosts
                .get_mut(&owner)
                .and_then(|host| host.page_mut(&active))
            {
                page.surface = Some(Surface::Offscreen {
                    win,
                    size: (width, height),
                });
            }
        }
        self.apply_zoom(owner, &active, zoom * scale);
        self.driver.post(
            "wc.op",
            json!({"wcId":wc,"op":"streamConfigure","args":{
                "rect":{"x":bounds.x - layout.bounds.x,"y":bounds.y - layout.bounds.y,"width":bounds.width,"height":bounds.height},
                "pixelWidth":js_round(bounds.width * dpr).max(1.0) as u64,"maxFps":max_fps,
                "surface":{"width":width,"height":height,"scale":scale}}}),
        );
        self.stream_visible(owner, &active, surface.visible);
    }

    // --- the agent ---

    fn release_agent_page(&self, wc: u64) {
        owned::hold(wc, false);
        super::spawn_tool(self, wc, "cursor", vec![Value::Null]);
        super::spawn_tool(self, wc, "clearAnnotations", vec![]);
    }

    /// Take the page back from the agent: its relay ends, the pointer goes, and a page held for a lost link is let go.
    pub(super) fn stop_agent(&mut self, owner: i64) {
        self.permits.remove(&owner);
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        if let Some(waiting) = host.redial.take() {
            self.set_state(owner, &waiting, |state| state.agent = None);
            self.send(owner);
        }
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        let Some(link) = host.agent.take() else {
            return;
        };
        let wc = host.page(&link.page).and_then(|page| page.wc);
        super::agent::stop(&self.driver, link.link);
        if let Some(wc) = wc {
            self.release_agent_page(wc);
        }
        self.set_state(owner, &link.page, |state| state.agent = None);
        self.send(owner);
    }

    /// A start and a later takeover can reach the shell out of order. The
    /// panel waits for this one-use permit before committing a still-live click.
    pub(super) fn prepare_agent(
        &mut self,
        owner: i64,
        request: &Value,
    ) -> Result<Value, WireError> {
        let tab = request["tabId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| invalid("Missing Preview chat"))?;
        let page = self
            .hosts
            .get(&owner)
            .map_or("", |host| host.active.as_str());
        if request["pageId"].as_str() != Some(page) {
            return Err(invalid("Preview page changed before sharing"));
        }
        self.next_link += 1;
        self.permits.insert(
            owner,
            (
                self.next_link,
                tab.to_owned(),
                page.to_owned(),
                request["reconnect"] == true,
            ),
        );
        let mut reply = self.window_state(owner);
        reply["agentPermit"] = json!(self.next_link);
        Ok(reply)
    }

    pub(super) fn claim_agent(&mut self, owner: i64, request: &Value) -> Result<(), WireError> {
        if self
            .permits
            .get(&owner)
            .is_some_and(|(permit, tab, page, reconnect)| {
                request["permit"].as_u64() == Some(*permit)
                    && request["tabId"].as_str() == Some(tab.as_str())
                    && request["pageId"].as_str() == Some(page.as_str())
                    && (request["reconnect"] == true) == *reconnect
            })
        {
            self.permits.remove(&owner);
            Ok(())
        } else {
            Err(invalid("Preview sharing was cancelled"))
        }
    }

    /// The agent's start: the page it will drive, and what its relay needs to be dialled (`agent::Start`).
    pub(super) fn agent_begin(
        &mut self,
        owner: i64,
        request: &Value,
    ) -> Result<(u64, Value), WireError> {
        let tab = request["tabId"].as_str().unwrap_or_default().to_owned();
        let host = self
            .hosts
            .get(&owner)
            .ok_or_else(|| invalid("Preview was closed"))?;
        let page = host.active();
        if tab.is_empty() || request["pageId"].as_str() != Some(page.id.as_str()) {
            return Err(invalid("Preview page changed before sharing"));
        }
        if page.kind == Kind::Visual {
            return Err(invalid("Agent browsing is for web pages, not visuals"));
        }
        let page_id = page.id.clone();
        let agent_tab = page
            .state
            .agent
            .as_ref()
            .and_then(|agent| agent["tabId"].as_str())
            .map(str::to_owned);
        if host.redial.as_deref() == Some(page_id.as_str())
            && agent_tab.as_deref() == Some(tab.as_str())
        {
            self.hosts.get_mut(&owner).expect("host").redial = None;
        } else if request["reconnect"] == true {
            return Err(invalid("Preview is no longer shared"));
        }
        self.stop_agent(owner);
        self.next_link += 1;
        let link = self.next_link;
        self.hosts.get_mut(&owner).expect("host").agent = Some(AgentLink {
            link,
            page: page_id.clone(),
        });
        let page = self.hosts[&owner].page(&page_id).expect("page");
        let wc = page.wc.ok_or_else(|| invalid("No page to drive"))?;
        let mirror = self.mirror(Some(wc));
        let params = json!({
            "link": link, "owner": owner, "wc": wc, "tabId": tab,
            "native":request["native"] == true,
            "url": request["url"].as_str().unwrap_or_default(), "token": request["token"].as_str().unwrap_or_default(), "pageUrl": mirror.url, "title": mirror.title,
            "persistentProfile": page.profile.is_some(),
        });
        owned::hold(wc, true);
        self.publish(owner, &page_id, |state| {
            state.agent = Some(json!({"tabId":tab,"attached":false,"lastAction":""}));
        });
        Ok((link, params))
    }

    /// The relay's word: its activity, its end, or a lost link that holds the page for the panel to redial.
    pub(super) fn agent_update(&mut self, link: u64, agent: &Value, hold: bool) {
        let Some((owner, page)) = self.hosts.iter().find_map(|(owner, host)| {
            host.agent
                .as_ref()
                .filter(|agent| agent.link == link)
                .map(|agent| (*owner, agent.page.clone()))
        }) else {
            return;
        };
        if hold {
            let host = self.hosts.get_mut(&owner).expect("host");
            host.agent = None;
            host.redial = Some(page.clone());
            if let Some(wc) = host.page(&page).and_then(|page| page.wc) {
                self.release_agent_page(wc);
            }
            self.set_state(owner, &page, |state| {
                if let Some(agent) = state.agent.as_mut() {
                    agent["attached"] = json!(false);
                    agent["reconnecting"] = json!(true);
                }
            });
            self.send(owner);
            return;
        }
        if agent.is_null() {
            let host = self.hosts.get_mut(&owner).expect("host");
            host.agent = None;
            if let Some(wc) = host.page(&page).and_then(|page| page.wc) {
                self.release_agent_page(wc);
            }
            self.set_state(owner, &page, |state| state.agent = None);
            self.send(owner);
            return;
        }
        self.publish(owner, &page, |state| {
            if let Some(current) = state.agent.as_mut() {
                current["attached"] = json!(agent["attached"].as_bool().unwrap_or(false));
                if let Some(action) = agent["lastAction"]
                    .as_str()
                    .filter(|action| !action.is_empty())
                {
                    current["lastAction"] = json!(action);
                }
            }
        });
    }

    /// The start failed or was taken back meanwhile: a link still in place ends.
    pub(super) fn agent_failed(&mut self, owner: i64, link: u64) {
        if self
            .hosts
            .get(&owner)
            .and_then(|host| host.agent.as_ref())
            .is_some_and(|agent| agent.link == link)
        {
            self.stop_agent(owner);
        }
    }

    // --- DevTools ---

    fn close_devtools(&mut self, owner: i64, page: &str) {
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        let win = host.app.map(|app| app.win);
        let Some(page) = host.page_mut(page) else {
            return;
        };
        let Some(dock) = page.devtools.take() else {
            return;
        };
        page.state.devtools = false;
        self.docks.remove(&dock.wc);
        owned::forget(dock.wc);
        if let Some(win) = win {
            self.view_op(dock.view, "detach", json!({"winId":win}));
        }
        self.driver
            .post("wc.op", json!({"wcId":dock.wc,"op":"close","args":{}}));
    }

    fn open_devtools(&mut self, owner: i64, page: &str) -> Result<(), WireError> {
        let host = self
            .hosts
            .get(&owner)
            .ok_or_else(|| invalid("Preview was closed"))?;
        let item = host
            .page(page)
            .ok_or_else(|| invalid("Unknown preview tab"))?;
        if item.devtools.is_some() {
            return Ok(());
        }
        let (Some(app), Some(Surface::View { .. })) = (host.app, item.surface) else {
            return Err(invalid("DevTools dock is for the desktop app"));
        };
        let Some(inspected) = item.wc.filter(|_| !item.state.crashed) else {
            return Err(invalid("No page to inspect"));
        };
        let partition = item.partition.clone();
        let (view, wc) = self.driver.ids();
        self.driver.post(
            "view.create",
            json!({"viewId":view,"wcId":wc,"webPreferences":{"session":partition,"nodeIntegration":false,
                "contextIsolation":true,"sandbox":true,"webSecurity":true,"navigateOnDragDrop":false,"inspect":inspected}}),
        );
        self.view_op(view, "setVisible", json!({"visible":false}));
        self.view_op(view, "attach", json!({"winId":app.win}));
        owned::own(wc);
        self.docks.insert(wc, (owner, page.to_owned()));
        let page = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
            .expect("page");
        page.devtools = Some(Dock { view, wc });
        page.state.devtools = true;
        Ok(())
    }

    /// The docked frontend ended by itself (its own close button) or could not open: the dock goes with it.
    fn devtools_ended(&mut self, owner: i64, page: &str, dock: u64) {
        let current = self
            .hosts
            .get(&owner)
            .and_then(|host| host.page(page))
            .and_then(|page| page.devtools.as_ref());
        if current.is_some_and(|current| current.wc == dock) {
            self.close_devtools(owner, page);
            self.place(owner);
            self.send(owner);
        }
    }

    // --- pages ---

    /// Ends the page's DevTools, its view or offscreen window and its stream; a freed page has none left.
    fn release_page(&mut self, owner: i64, page: &str) {
        self.close_devtools(owner, page);
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let win = host.app.map(|app| app.win);
        let Some(item) = host.page(page) else {
            return;
        };
        if item.freed.is_some() {
            return;
        }
        let (surface, wc) = (item.surface, item.wc);
        match surface {
            Some(Surface::View { view }) => {
                if let Some(win) = win {
                    self.view_op(view, "detach", json!({"winId":win}));
                }
                if let Some(wc) = wc {
                    self.driver
                        .post("wc.op", json!({"wcId":wc,"op":"close","args":{}}));
                }
            }
            Some(Surface::Offscreen { win, .. }) => {
                self.driver
                    .post("win.op", json!({"winId":win,"op":"destroy","args":{}}));
            }
            None => {}
        }
        if let Some(wc) = wc {
            owned::forget(wc);
            self.by_wc.remove(&wc);
            self.mirrors.remove(&wc);
        }
    }

    fn close_page(&mut self, owner: i64, page: &str) {
        let held = self.hosts.get(&owner).is_some_and(|host| {
            host.agent.as_ref().is_some_and(|agent| agent.page == page)
                || host.redial.as_deref() == Some(page)
        });
        if held {
            self.stop_agent(owner);
        }
        self.stop_retry(owner, page, false);
        if let Some(auth) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
            .and_then(|page| page.auth.take())
        {
            (auth.answer)(Ok(Value::Null));
        }
        self.release_page(owner, page);
        self.memory_closed(page);
    }

    pub(super) fn dispose(&mut self, owner: i64) {
        self.stop_agent(owner);
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let pages: Vec<String> = host.pages.iter().map(|page| page.id.clone()).collect();
        for page in &pages {
            self.close_page(owner, page);
        }
        let Some(host) = self.hosts.remove(&owner) else {
            return;
        };
        owned::owner(owner, host.app, false);
        // The sessions outlive the Preview (one pair per window); what this one browsed does not.
        for partition in [&host.sessions.web, &host.sessions.visual] {
            for op in ["clearStorageData", "clearCache"] {
                self.driver.post(
                    "session.op",
                    json!({"partition":partition,"op":op,"args":{}}),
                );
            }
        }
    }

    pub(super) fn load_into(&mut self, owner: i64, page: &str, url: &str) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        item.state.url = url.to_owned();
        item.state.title = String::new();
        item.state.loading = true;
        item.state.error = None;
        item.state.visual = Self::visual_view(item);
        let wc = item.wc;
        self.send(owner);
        if let Some(wc) = wc {
            self.driver.post(
                "wc.op",
                json!({"wcId":wc,"op":"loadURL","args":{"url":url}}),
            );
        }
    }

    /// Show `shown` (a visual's version and address from the core's catalog) in `page`, which must be of its session.
    fn load_visual(&mut self, owner: i64, page: &str, shown: &Value) -> Result<(), WireError> {
        let item = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
            .ok_or_else(|| invalid("Unknown preview tab"))?;
        if Kind::parse(&shown["session"]) != Some(item.kind) {
            return Err(invalid("Visual in the wrong session"));
        }
        let view = shown["view"].clone();
        item.visual = Some(Visual {
            id: view["id"].as_str().unwrap_or_default().to_owned(),
            version: view["version"].as_u64().unwrap_or_default(),
            view,
        });
        let url = shown["url"].as_str().unwrap_or_default().to_owned();
        self.load_into(owner, page, &url);
        Ok(())
    }

    /// A sandboxed page in one of the owner's sessions: a view in its app window, or a viewer's offscreen window whose
    /// paints the shell streams. Both carry the same rules (`mod.rs` routes their events here).
    fn create_page(
        &mut self,
        owner: i64,
        kind: Kind,
        id: Option<String>,
        profile: Option<Value>,
    ) -> Result<Page, WireError> {
        let host = self
            .hosts
            .get(&owner)
            .ok_or_else(|| invalid("Preview was closed"))?;
        // A persistent profile is for this computer's own window and web pages only (never a visual).
        if profile.is_some() && (host.app.is_none() || kind != Kind::Web) {
            return Err(invalid(
                "A persistent profile's page is a web page of an app window",
            ));
        }
        let app = host.app;
        let partition = match profile.as_ref().and_then(|profile| profile["id"].as_str()) {
            Some(profile) => self.profile_session(profile),
            None if kind == Kind::Web => host.sessions.web.clone(),
            None => host.sessions.visual.clone(),
        };
        let id = id.unwrap_or_else(new_id);
        let preferences = json!({"previewPanel":kind.name(),"session":partition,"nodeIntegration":false,
            "contextIsolation":true,"sandbox":true,"webSecurity":true,"navigateOnDragDrop":false});
        let (surface_id, wc) = self.driver.ids();
        let surface = if let Some(app) = app {
            self.driver.post(
                "view.create",
                json!({"viewId":surface_id,"wcId":wc,"webPreferences":preferences}),
            );
            self.view_op(surface_id, "setVisible", json!({"visible":false}));
            self.view_op(surface_id, "attach", json!({"winId":app.win}));
            Surface::View { view: surface_id }
        } else {
            let mut preferences = preferences;
            preferences["offscreen"] = json!(true);
            preferences["backgroundThrottling"] = json!(false);
            self.driver.post(
                "win.create",
                json!({"winId":surface_id,"wcId":wc,"options":{"show":false,"width":390,"height":844,
                    "useContentSize":true,"webPreferences":preferences}}),
            );
            Surface::Offscreen {
                win: surface_id,
                size: (390, 844),
            }
        };
        owned::own(wc);
        self.by_wc.insert(wc, (owner, id.clone()));
        self.mirrors.insert(wc, Mirror::default());
        self.driver.post(
            "wc.op",
            json!({"wcId":wc,"op":"watchEvents","args":{"names":WATCHED}}),
        );
        let stream = if app.is_none() {
            let mut args = default_stream_geometry();
            args["tab"] = json!(id);
            args["viewer"] = json!(owner);
            self.driver
                .post("wc.op", json!({"wcId":wc,"op":"streamOpen","args":args}));
            Some(true)
        } else {
            None
        };
        // WebRTC is no CSP directive: over UDP it would leave a visual's page directly; over TCP it takes the dead proxy.
        if kind == Kind::Visual {
            self.driver.post(
                "wc.op",
                json!({"wcId":wc,"op":"setWebRTCIPHandlingPolicy","args":{"policy":"disable_non_proxied_udp"}}),
            );
        }
        Ok(Page {
            id,
            wc: Some(wc),
            surface: Some(surface),
            kind,
            partition,
            state: PageState::empty(kind, profile.clone()),
            profile,
            factor: 1.0,
            visual: None,
            last_input: 0.0,
            stream,
            retry: None,
            find: None,
            hovering: false,
            auth: None,
            freed: None,
            background_activity: false,
            devtools: None,
            stall: 0,
            problems_pending: false,
            last_title: None,
            web_audio: false,
        })
    }

    pub(super) fn open_page(
        &mut self,
        owner: i64,
        kind: Kind,
        show: bool,
        profile: Option<Value>,
    ) -> Result<String, WireError> {
        let page = self.create_page(owner, kind, None, profile)?;
        let id = page.id.clone();
        self.hosts.get_mut(&owner).expect("host").pages.push(page);
        if show {
            self.select(owner, &id);
        } else {
            self.report_shown(owner);
            self.send(owner);
        }
        Ok(id)
    }

    pub(super) fn select(&mut self, owner: i64, shown: &str) {
        let freed = self
            .hosts
            .get(&owner)
            .and_then(|host| host.page(shown))
            .is_some_and(|page| page.freed.is_some());
        if freed {
            self.wake(owner, shown);
        }
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let other_agent = host.agent.as_ref().is_some_and(|agent| agent.page != shown)
            || host.redial.as_deref().is_some_and(|page| page != shown);
        if other_agent {
            self.stop_agent(owner);
        }
        let host = &self.hosts[&owner];
        if host.active != shown {
            // A viewer's poll held on the page it leaves must not keep the next one waiting.
            let leaving = host.active();
            self.stream_op(leaving, "streamRelease");
            self.hosts.get_mut(&owner).expect("host").active = shown.to_owned();
        }
        self.place(owner);
        if let Some(page) = self.hosts.get(&owner).and_then(|host| host.page(shown)) {
            self.stream_op(page, "streamRefresh");
        }
        self.watch_hover(owner, shown);
        self.send(owner);
    }

    /// Close one tab; closing the last leaves a fresh empty one.
    pub(super) fn remove_page(&mut self, owner: i64, target: &str) {
        let Some(index) = self
            .hosts
            .get(&owner)
            .and_then(|host| host.pages.iter().position(|page| page.id == target))
        else {
            return;
        };
        self.close_page(owner, target);
        let host = self.hosts.get_mut(&owner).expect("host");
        host.pages.remove(index);
        let was_active = host.active == target;
        // The page that was shown is gone: the next one is shown (it has nothing to release).
        if host.pages.is_empty() {
            if let Ok(page) = self.create_page(owner, Kind::Web, None, None) {
                let id = page.id.clone();
                let host = self.hosts.get_mut(&owner).expect("host");
                host.pages.push(page);
                host.active.clone_from(&id);
                self.select(owner, &id);
            }
        } else if was_active {
            let next = host.pages[index.min(host.pages.len() - 1)].id.clone();
            host.active.clone_from(&next);
            self.select(owner, &next);
        } else {
            self.send(owner);
        }
    }

    /// Put a new page of session `kind` in `old`'s place (shown if `old` was), and close `old`.
    fn replace_page(&mut self, owner: i64, old: &str, kind: Kind) -> Result<String, WireError> {
        let page = self.create_page(owner, kind, None, None)?;
        let id = page.id.clone();
        let host = self.hosts.get_mut(&owner).expect("host");
        let index = host
            .pages
            .iter()
            .position(|page| page.id == old)
            .expect("old page");
        host.pages.insert(index + 1, page);
        self.close_page(owner, old);
        let host = self.hosts.get_mut(&owner).expect("host");
        host.pages.remove(index);
        if host.active == old {
            // Not shown yet: `select` below shows it.
            host.active = id.clone();
            let shown = host.active.clone();
            self.select(owner, &shown);
        } else {
            self.send(owner);
        }
        Ok(id)
    }

    /// Show a visual in the tab that shows it, else in an empty shown tab (only when `show`), else in a new tab; at the
    /// tab limit it replaces the shown page when `show` and is skipped otherwise. A tab already on that version keeps
    /// its page. A file or inline visual never takes over a page another one showed (each has its own cookie jar), nor
    /// does any visual take a persistent profile's page.
    pub(super) fn show_visual(
        &mut self,
        owner: i64,
        shown: &Value,
        show: bool,
    ) -> Result<(), WireError> {
        let visual_id = shown["view"]["id"].as_str().unwrap_or_default().to_owned();
        let wanted = shown["view"]["version"].as_u64().unwrap_or_default();
        let kind =
            Kind::parse(&shown["session"]).ok_or_else(|| invalid("Visual in the wrong session"))?;
        let host = self
            .hosts
            .get(&owner)
            .ok_or_else(|| invalid("Preview was closed"))?;
        let keeps = |page: &Page| {
            page.kind == kind
                && page.profile.is_none()
                && !(kind == Kind::Visual
                    && page
                        .visual
                        .as_ref()
                        .is_some_and(|visual| visual.id != visual_id))
        };
        let showing = host.pages.iter().find(|page| {
            page.visual
                .as_ref()
                .is_some_and(|visual| visual.id == visual_id)
        });
        let active = host.active();
        let target = if let Some(page) = showing {
            Some((page.id.clone(), keeps(page)))
        } else if show && active.state.url.is_empty() && active.visual.is_none() {
            Some((active.id.clone(), keeps(active)))
        } else if host.pages.len() < TAB_LIMIT {
            None
        } else if show {
            Some((active.id.clone(), keeps(active)))
        } else {
            return Ok(());
        };
        let target = match target {
            Some((page, true)) => page,
            Some((page, false)) => self.replace_page(owner, &page, kind)?,
            None => self.open_page(owner, kind, false, None)?,
        };
        let page = self.hosts[&owner].page(&target).expect("target");
        if page
            .visual
            .as_ref()
            .is_some_and(|visual| visual.id == visual_id && visual.version == wanted)
        {
            // Same version, kept page: a new label still shows.
            if let Some(page) = self
                .hosts
                .get_mut(&owner)
                .and_then(|host| host.page_mut(&target))
                && let Some(visual) = page.visual.as_mut()
            {
                visual.view = shown["view"].clone();
            }
            self.publish(owner, &target, |_| {});
        } else {
            self.load_visual(owner, &target, shown)?;
        }
        if show {
            self.select(owner, &target);
        }
        Ok(())
    }

    /// Show a freed tab again: a new page under the same tab id, with its zoom, frame and colour scheme, loads the
    /// address it was on (its history is not kept) and says it was freed.
    pub(super) fn wake(&mut self, owner: i64, freed: &str) {
        let Some(old) = self.hosts.get(&owner).and_then(|host| host.page(freed)) else {
            return;
        };
        let Some(url) = old.freed.clone() else {
            return;
        };
        let (kind, profile, state, visual) = (
            old.kind,
            old.profile.clone(),
            old.state.clone(),
            old.visual.clone(),
        );
        let Ok(mut page) = self.create_page(owner, kind, Some(freed.to_owned()), profile) else {
            return;
        };
        page.state.zoom = state.zoom;
        page.state.viewport = state.viewport.clone();
        page.state.color_scheme = state.color_scheme.clone();
        page.state.notice = Some(json!({"kind":"freed"}));
        page.visual = visual;
        let wc = page.wc;
        let host = self.hosts.get_mut(&owner).expect("host");
        let index = host
            .pages
            .iter()
            .position(|page| page.id == freed)
            .expect("freed page");
        host.pages[index] = page;
        if state.color_scheme != "system"
            && let Some(wc) = wc
        {
            self.driver.post(
                "wc.cdp.send",
                json!({"wcId":wc,"method":"Emulation.setEmulatedMedia",
                    "params":{"features":[{"name":"prefers-color-scheme","value":state.color_scheme}]}}),
            );
        }
        self.load_into(owner, freed, &url);
    }

    // --- sessions ---

    /// The owner's two in-memory sessions (its tabs share them, every Preview of the window reuses them), set up once.
    pub(super) fn sessions_of(&mut self, label: String) -> Sessions {
        if let Some(known) = self.sessions.get(&label) {
            return known.clone();
        }
        let web = format!("preview-{label}");
        let visual = format!("preview-visual-{label}");
        let op = |partition: &str, op: &str, args: Value| {
            self.driver.post(
                "session.op",
                json!({"partition":partition,"op":op,"args":args}),
            );
        };
        for partition in [&web, &visual] {
            self.driver.post(
                "session.create",
                json!({"partition":partition,"cache":true}),
            );
            // No page can hold the camera, microphone or screen, or show notifications.
            op(partition, "setPermissions", json!({"mode":"deny-all"}));
        }
        // Visual pages: only the files the core's `visual.file` resolves for that visual, never cached across versions.
        op(&visual, "handleScheme", json!({"scheme":"omp-visual"}));
        // Neither session saves files; a web page's download may go to the system browser instead.
        op(&visual, "setDownloads", json!({"mode":"deny"}));
        op(&web, "setDownloads", json!({"mode":"deny"}));
        let (ready, receive) = tokio::sync::watch::channel(None);
        let proxied = self.driver.call(
            "session.op",
            json!({"partition":visual,"op":"setProxy","args":visual_no_route()}),
        );
        self.driver.spawn(Box::pin(async move {
            let _ = ready.send(Some(
                proxied.await.map(|_| ()).map_err(|error| error.message),
            ));
        }));
        let sessions = Sessions {
            web,
            visual,
            ready: receive,
        };
        self.sessions.insert(label, sessions.clone());
        sessions
    }

    /// Each persistent profile's session: one for every window (the profile is the person's), set up once.
    fn profile_session(&mut self, id: &str) -> String {
        let partition = format!("preview-profile-{id}");
        if self.profile_sessions.insert(partition.clone()) {
            self.driver.post(
                "session.create",
                json!({"partition":partition,"cache":true}),
            );
            for (op, args) in [
                ("setPermissions", json!({"mode":"deny-all"})),
                ("setDownloads", json!({"mode":"deny"})),
            ] {
                self.driver.post(
                    "session.op",
                    json!({"partition":partition,"op":op,"args":args}),
                );
            }
        }
        partition
    }

    pub(super) fn close_profile_tabs(&mut self, id: &str) {
        let targets: Vec<(i64, String)> = self
            .hosts
            .iter()
            .flat_map(|(owner, host)| {
                host.pages
                    .iter()
                    .filter(|page| {
                        page.profile
                            .as_ref()
                            .is_some_and(|profile| profile["id"] == id)
                    })
                    .map(|page| (*owner, page.id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (owner, page) in targets {
            self.remove_page(owner, &page);
        }
    }

    /// The owner's Preview, made on its first command. A host whose app page was replaced (a reload) is disposed first.
    pub(super) fn ensure(&mut self, owner: i64) -> Result<(), WireError> {
        if let Some(host) = self.hosts.get(&owner)
            && host.app.is_some_and(|app| !self.driver.current(&app))
        {
            self.dispose(owner);
        }
        if self.hosts.contains_key(&owner) {
            return Ok(());
        }
        let app = if owner > 0 {
            Some(
                self.driver
                    .app(owner.unsigned_abs())
                    .ok_or_else(|| invalid("Invalid preview owner"))?,
            )
        } else if owner < 0 {
            None
        } else {
            return Err(invalid("Invalid preview owner"));
        };
        // No browser to run: nothing is made, and the owner shows how to get one.
        self.driver.browser()?;
        let label = app.map_or_else(
            || format!("web-{}", owner.unsigned_abs()),
            |app| app.win.to_string(),
        );
        let sessions = self.sessions_of(label);
        self.hosts.insert(
            owner,
            Host {
                owner,
                app,
                sessions,
                pages: Vec::new(),
                active: String::new(),
                agent: None,
                redial: None,
                page_opens: Vec::new(),
                layout: None,
                remote: false,
            },
        );
        let first = match self.create_page(owner, Kind::Web, None, None) {
            Ok(page) => page,
            Err(error) => {
                self.hosts.remove(&owner);
                return Err(error);
            }
        };
        let host = self.hosts.get_mut(&owner).expect("host");
        host.active = first.id.clone();
        host.pages.push(first);
        owned::owner(owner, app, true);
        if app.is_none() {
            super::fetch_host_scale(self);
        }
        // The owner hears its new Preview at once: the missing-browser notice it may show gives way to it.
        self.send(owner);
        Ok(())
    }

    // --- the page's own events ---

    pub(super) fn on_state(&mut self, wc: u64, state: &Value) {
        if let Some(mirror) = self.mirrors.get_mut(&wc) {
            mirror.apply(state);
        }
    }

    pub(super) fn on_win_state(&mut self, win: u64, state: &Value) {
        let bounds = &state["contentBounds"];
        if let (Some(width), Some(height)) = (bounds["width"].as_f64(), bounds["height"].as_f64()) {
            self.win_sizes.insert(win, [width, height]);
        }
    }

    pub(super) fn on_win_event(&mut self, win: u64, name: &str) {
        let owners: Vec<i64> = self
            .hosts
            .values()
            .filter(|host| host.app.is_some_and(|app| app.win == win))
            .map(|host| host.owner)
            .collect();
        for owner in owners {
            match name {
                // Settled window dimensions arrive: re-place so the native view is never clipped by a stale size.
                "resize" => self.place(owner),
                "closed" => self.dispose(owner),
                _ => {}
            }
        }
        if name == "closed" {
            self.win_sizes.remove(&win);
        }
    }

    /// An event of an owner's renderer: only its own page load ends the Preview, not a frame or an in-page change.
    pub(super) fn on_owner_event(&mut self, renderer: u64, name: &str, args: &Value) {
        let owner = renderer as i64;
        let ends = match name {
            "destroyed" => true,
            "did-start-navigation" => {
                args[0]["isMainFrame"] == true && args[0]["isSameDocument"] != true
            }
            _ => false,
        };
        if ends && self.hosts.contains_key(&owner) {
            self.dispose(owner);
        }
    }

    pub(super) fn on_event(&mut self, wc: u64, name: &str, args: &Value) {
        if let Some((owner, page)) = self.docks.get(&wc).cloned() {
            if name == "destroyed" {
                self.devtools_ended(owner, &page, wc);
            }
            return;
        }
        let Some((owner, page)) = self.by_wc.get(&wc).cloned() else {
            return;
        };
        let now = self.driver.now();
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        let shown_now = host.shown_now(&page);
        let is_active = host.active == page;
        let Some(item) = host.page_mut(&page) else {
            return;
        };
        if item.wc != Some(wc) {
            return;
        }
        let kind = item.kind;
        match name {
            "console-message" => {
                let detail = &args[0];
                let level = detail["level"].as_str().unwrap_or_default();
                if level != "error" && level != "warning" {
                    return;
                }
                let problem = json!({
                    "level": level,
                    "message": utf16_prefix(detail["message"].as_str().unwrap_or_default(), PROBLEM_TEXT_MAX),
                    "source": detail["sourceId"].as_str().unwrap_or_default(),
                    "line": detail["lineNumber"].as_i64().unwrap_or_default(),
                });
                item.state.problems.push(problem);
                let excess = item.state.problems.len().saturating_sub(PROBLEM_LIMIT);
                item.state.problems.drain(..excess);
                if !item.problems_pending {
                    item.problems_pending = true;
                    self.driver.after(
                        Duration::from_millis(PROBLEMS_MS),
                        Box::new(move |tabs: &mut Tabs| {
                            if let Some(item) = tabs
                                .hosts
                                .get_mut(&owner)
                                .and_then(|host| host.page_mut(&page))
                            {
                                item.problems_pending = false;
                                tabs.publish(owner, &page, |_| {});
                            }
                        }),
                    );
                }
            }
            "unresponsive" => self.publish(owner, &page, |state| {
                state.notice = Some(json!({"kind":"unresponsive"}))
            }),
            "responsive" => self.publish(owner, &page, |state| {
                if state.notice_kind() == Some("unresponsive") {
                    state.notice = None;
                }
            }),
            "did-start-navigation" => {
                let detail = &args[0];
                if detail["isMainFrame"] != true || detail["isSameDocument"] == true {
                    return;
                }
                let token = self.token();
                self.set_stall(owner, &page, token);
                self.driver.after(
                    LOAD_STALL,
                    Box::new(move |tabs: &mut Tabs| {
                        let Some(item) = tabs
                            .hosts
                            .get_mut(&owner)
                            .and_then(|host| host.page_mut(&page))
                        else {
                            return;
                        };
                        if item.stall != token {
                            return;
                        }
                        item.stall = 0;
                        // Another notice (a refused download or link, an unresponsive page) is more urgent and stays.
                        if item.state.notice.is_none() {
                            tabs.publish(owner, &page, |state| {
                                state.notice = Some(json!({"kind":"slow"}))
                            });
                        }
                    }),
                );
            }
            "destroyed" => {
                item.stall = 0;
                item.retry = None;
            }
            "input-event" => {
                if matches!(args[0]["type"].as_str(), Some("mouseUp" | "keyUp")) {
                    item.last_input = now;
                }
            }
            "did-start-loading" => {
                let retrying = item.retry.is_some();
                self.publish(owner, &page, |state| {
                    if !retrying {
                        state.error = None;
                    }
                    state.crashed = false;
                    state.hover_url = String::new();
                    if state.notice_kind() == Some("check") {
                        state.notice = None;
                    }
                });
            }
            "did-stop-loading" => {
                self.end_stall(owner, &page);
                self.publish(owner, &page, |_| {});
                if is_active {
                    self.watch_hover(owner, &page);
                } else if kind == Kind::Web {
                    // Memory Saver's edit watch starts with the page tools on each web document.
                    super::spawn_tool(self, wc, "watchEdits", Vec::new());
                }
            }
            "did-navigate" => {
                let url = args[0].as_str().unwrap_or_default();
                item.background_activity = false;
                // The retried server answered: its page replaces the failure. Chromium's own error page is no answer.
                let answered = item.retry.is_some() && !url.starts_with("chrome-error:");
                if answered {
                    item.retry = None;
                }
                // A visual's page that leaves its own address no longer shows it.
                if kind == Kind::Visual
                    && let Some(visual) = item.visual.as_mut()
                {
                    match visual_destination(Some(&visual.id), url).flatten() {
                        Some(version) => visual.version = version,
                        None => item.visual = None,
                    }
                }
                let stream = item.stream.is_some();
                if answered {
                    self.publish(owner, &page, |state| {
                        state.error = None;
                        state.retrying = false;
                    });
                }
                // Chromium keeps zoom per origin; the person's level follows the page across origins.
                if is_active {
                    self.place(owner);
                }
                // A viewer's frame must show the new page now, not at the next paint tick.
                if stream {
                    self.driver
                        .post("wc.op", json!({"wcId":wc,"op":"streamRefresh","args":{}}));
                }
                self.publish(owner, &page, |state| state.problems.clear());
                self.end_stall(owner, &page);
            }
            "did-navigate-in-page" => self.publish(owner, &page, |_| {}),
            "page-title-updated" => {
                let mirror = self.mirrors.get(&wc).cloned().unwrap_or_default();
                let Some(item) = self
                    .hosts
                    .get_mut(&owner)
                    .and_then(|host| host.page_mut(&page))
                else {
                    return;
                };
                // A title that changes while nobody sees the page and it is not loading is background activity.
                if item
                    .last_title
                    .as_ref()
                    .is_some_and(|last| *last != mirror.title)
                    && !mirror.loading
                    && !shown_now
                {
                    item.background_activity = true;
                }
                item.last_title = Some(mirror.title);
                self.publish(owner, &page, |_| {});
            }
            "did-fail-load" => {
                let code = args[0].as_i64().unwrap_or_default();
                // -3 (aborted) is also a newer navigation replacing this one.
                if args[3] != true || code == -3 {
                    return;
                }
                let description = args[1].as_str().unwrap_or_default().to_owned();
                let url = args[2].as_str().unwrap_or_default().to_owned();
                self.end_stall(owner, &page);
                let again = kind == Kind::Web
                    && RETRYABLE_LOAD_ERRORS.contains(&code)
                    && dev_server_url(&url);
                if !again {
                    self.stop_retry(owner, &page, false);
                } else {
                    let token = self.token();
                    let item = self
                        .hosts
                        .get_mut(&owner)
                        .and_then(|host| host.page_mut(&page))
                        .expect("page");
                    if item.retry.as_ref().is_none_or(|retry| retry.url != url) {
                        item.retry = Some(Retry {
                            url,
                            attempts: 0,
                            token,
                        });
                    }
                }
                self.publish(owner, &page, |state| {
                    state.error = Some(description);
                    state.loading = false;
                    state.retrying = again;
                });
                if again {
                    self.schedule_retry(owner, &page);
                }
            }
            "render-process-gone" => {
                item.stall = 0;
                let surface = item.surface;
                let dock = item.devtools.as_ref().map(|dock| dock.view);
                if let Some(Surface::View { view }) = surface {
                    self.view_op(view, "setVisible", json!({"visible":false}));
                }
                self.stream_visible(owner, &page, false);
                // Its DevTools stay open (they show the page reconnect), out of the crash notice's way.
                if let Some(dock) = dock {
                    self.view_op(dock, "setVisible", json!({"visible":false}));
                }
                self.publish(owner, &page, |state| {
                    state.crashed = true;
                    state.loading = false;
                    state.notice = None;
                });
            }
            "devtools-closed" => {
                if let Some(dock) = args[0]["devtools"].as_u64() {
                    self.devtools_ended(owner, &page, dock);
                }
            }
            "preview-stream-pinch" => {
                let Some(scale) = args[0]
                    .as_f64()
                    .filter(|scale| scale.is_finite() && *scale > 0.0)
                else {
                    return;
                };
                item.state.zoom = clamp_zoom(item.state.zoom * scale);
                self.place(owner);
                self.publish(owner, &page, |_| {});
            }
            _ => {}
        }
    }

    fn set_stall(&mut self, owner: i64, page: &str, token: u64) {
        if let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        {
            item.stall = token;
        }
    }

    fn end_stall(&mut self, owner: i64, page: &str) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        item.stall = 0;
        if item.state.notice_kind() == Some("slow") {
            self.publish(owner, page, |state| state.notice = None);
        }
    }

    /// Ends the page's retry of a dev server that refused it (a person's own navigation replaces it).
    pub(super) fn stop_retry(&mut self, owner: i64, page: &str, announce: bool) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        if item.retry.take().is_none() && !announce {
            return;
        }
        if item.state.retrying {
            self.publish(owner, page, |state| state.retrying = false);
        }
    }

    fn schedule_retry(&mut self, owner: i64, page: &str) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        let Some(retry) = item.retry.as_ref() else {
            return;
        };
        if retry.attempts >= RETRY_MAX_ATTEMPTS {
            self.stop_retry(owner, page, false);
            return;
        }
        let delay = RETRY_DELAYS_MS[(retry.attempts as usize).min(RETRY_DELAYS_MS.len() - 1)];
        let token = retry.token;
        let page = page.to_owned();
        self.driver.after(
            Duration::from_millis(delay),
            Box::new(move |tabs: &mut Tabs| {
                let Some(host) = tabs.hosts.get_mut(&owner) else {
                    return;
                };
                // A page nobody sees is not loaded again; it waits its turn (only real attempts count).
                let shown = host.shown_now(&page);
                let Some(item) = host.page_mut(&page) else {
                    return;
                };
                let (Some(retry), Some(wc)) = (item.retry.as_mut(), item.wc) else {
                    return;
                };
                if retry.token != token {
                    return;
                }
                if shown {
                    retry.attempts += 1;
                    let url = retry.url.clone();
                    tabs.driver.post(
                        "wc.op",
                        json!({"wcId":wc,"op":"loadURL","args":{"url":url}}),
                    );
                }
                tabs.schedule_retry(owner, &page);
            }),
        );
    }

    /// Follows the link under the pointer while the page is shown: one waiting call answers each change.
    fn watch_hover(&mut self, owner: i64, page: &str) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        let Some(wc) = item.wc else {
            return;
        };
        if item.hovering || item.kind == Kind::Visual {
            return;
        }
        item.hovering = true;
        super::spawn_hover(self, owner, page.to_owned(), wc);
    }

    pub(super) fn hover_seen(
        &mut self,
        owner: i64,
        page: &str,
        wc: u64,
        href: Option<&str>,
    ) -> bool {
        let Some(host) = self.hosts.get_mut(&owner) else {
            return false;
        };
        let is_active = host.active == page;
        let Some(item) = host.page_mut(page) else {
            return false;
        };
        let current = item.wc == Some(wc) && is_active;
        let Some(href) = href.filter(|_| current) else {
            item.hovering = false;
            return false;
        };
        let shown = preview_url(href).unwrap_or_default();
        if shown != item.state.hover_url {
            self.publish(owner, page, |state| state.hover_url = shown);
        }
        true
    }

    // --- what a page asks of its owner ---

    /// The page asked to open a window (a popup, `target=_blank`): a web page's opens a web tab of this Preview under
    /// the same URL rules, behind the agent's page while an agent drives; a visual's never opens. `url` is the
    /// checked address, None when it may not be shown.
    pub(super) fn window_open(&mut self, wc: u64, url: Option<String>) {
        let Some((owner, page)) = self.by_wc.get(&wc).cloned() else {
            return;
        };
        let Some(host) = self.hosts.get_mut(&owner) else {
            return;
        };
        let Some(item) = host.page(&page) else {
            return;
        };
        let (kind, profile) = (item.kind, item.profile.clone());
        if kind == Kind::Visual {
            self.offer_link(owner, &page, url);
            return;
        }
        let now = self.driver.now();
        host.page_opens.retain(|at| now - at < PAGE_OPENS_WINDOW_MS);
        let Some(url) = url else {
            return;
        };
        if host.pages.len() < TAB_LIMIT && host.page_opens.len() < PAGE_OPENS_PER_WINDOW {
            host.page_opens.push(now);
            let show = host.agent.is_none();
            // A popup stays in its opener's profile (a sign-in window must reach the same cookies).
            if let Ok(opened) = self.open_page(owner, Kind::Web, show, profile) {
                self.load_into(owner, &opened, &url);
            }
        }
    }

    /// A web address a visual's page tried to reach: right after the person's own click or key on the page the panel
    /// offers it to open in a new web tab.
    pub(super) fn offer_link(&mut self, owner: i64, page: &str, url: Option<String>) {
        let now = self.driver.now();
        let Some(item) = self.hosts.get(&owner).and_then(|host| host.page(page)) else {
            return;
        };
        if let Some(url) = url.filter(|_| now - item.last_input <= GESTURE_WINDOW_MS) {
            self.publish(owner, page, |state| {
                state.notice = Some(json!({"kind":"link","url":url}))
            });
        }
    }

    /// A server asks the person to sign in: the panel asks, the answer goes to this one challenge and nothing keeps it.
    /// A newer challenge replaces an unanswered one.
    pub(super) fn login(&mut self, wc: u64, params: &Value, answer: crate::native_sink::Answer) {
        let Some((owner, page)) = self.by_wc.get(&wc).cloned() else {
            answer(Ok(Value::Null));
            return;
        };
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(&page))
        else {
            answer(Ok(Value::Null));
            return;
        };
        if item.kind != Kind::Web {
            answer(Ok(Value::Null));
            return;
        }
        if let Some(previous) = item.auth.take() {
            (previous.answer)(Ok(Value::Null));
        }
        self.auth_prompts += 1;
        let id = self.auth_prompts;
        let item = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(&page))
            .expect("page");
        item.auth = Some(Auth { id, answer });
        let origin = params["url"]
            .as_str()
            .and_then(|url| url::Url::parse(url).ok())
            .map(|url| url.origin().ascii_serialization())
            .filter(|origin| origin != "null")
            .unwrap_or_default();
        let realm = params["realm"].as_str().unwrap_or_default().to_owned();
        let timeout_page = page.clone();
        self.driver.after(
            AUTH_PROMPT,
            Box::new(move |tabs: &mut Tabs| tabs.answer_auth(owner, &timeout_page, id, None)),
        );
        self.publish(owner, &page, |state| {
            state.auth = Some(json!({"id":id,"origin":origin,"realm":realm}))
        });
    }

    fn answer_auth(
        &mut self,
        owner: i64,
        page: &str,
        id: u64,
        credentials: Option<(String, String)>,
    ) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        if item.auth.as_ref().is_none_or(|auth| auth.id != id) {
            return;
        }
        let auth = item.auth.take().expect("auth");
        if item
            .state
            .auth
            .as_ref()
            .is_some_and(|shown| shown["id"] == id)
        {
            self.publish(owner, page, |state| state.auth = None);
        }
        (auth.answer)(Ok(credentials.map_or(
            Value::Null,
            |(username, password)| json!({"username":username,"password":password}),
        )));
    }

    /// The page started a download the Preview refused: its tab may offer the address to the system browser.
    pub(super) fn download(&mut self, wc: u64, url: Option<String>, filename: &str) {
        let Some((owner, page)) = self.by_wc.get(&wc).cloned() else {
            return;
        };
        if let Some(url) = url {
            let filename = filename.to_owned();
            self.publish(owner, &page, |state| {
                state.notice = Some(json!({"kind":"download","url":url,"filename":filename}));
            });
        }
    }

    // --- commands ---

    /// The synchronous part of a `preview:command` on the owner's Preview; `url` is a `load` or `newTab` address
    /// already checked (`mod.rs`).
    pub(super) fn command(
        &mut self,
        owner: i64,
        request: &Value,
        url: Option<String>,
    ) -> Result<(), WireError> {
        let action = request["action"].as_str().unwrap_or_default();
        let host = self
            .hosts
            .get(&owner)
            .ok_or_else(|| invalid("Preview was closed"))?;
        let page = host.active.clone();
        let wc = host.active().wc;
        let kind = host.active().kind;
        let tabs = host.pages.len();
        match action {
            "agentStop" => self.stop_agent(owner),
            "newTab" => {
                if tabs >= TAB_LIMIT {
                    return Err(invalid("Too many preview tabs"));
                }
                let profile = request
                    .get("profile")
                    .filter(|profile| profile.is_object())
                    .cloned();
                let opened = self.open_page(owner, Kind::Web, true, profile)?;
                if let Some(url) = url {
                    self.load_into(owner, &opened, &url);
                }
            }
            "selectTab" | "closeTab" => {
                let id = request["id"].as_str().unwrap_or_default();
                if host.page(id).is_none() {
                    return Err(invalid("Unknown preview tab"));
                }
                if action == "selectTab" {
                    self.select(owner, id);
                } else {
                    self.remove_page(owner, id);
                }
            }
            "layout" => {
                let bounds: Bounds = serde_json::from_value(request["bounds"].clone())
                    .map_err(|_| invalid("Invalid preview layout"))?;
                let dpr = request["dpr"]
                    .as_f64()
                    .filter(|dpr| dpr.is_finite())
                    .map_or(1.0, |dpr| dpr.clamp(0.5, 4.0));
                let visible = request["visible"] == true;
                self.hosts.get_mut(&owner).expect("host").layout = Some(Placed {
                    bounds,
                    visible,
                    dpr,
                });
                self.place(owner);
            }
            "zoom" | "zoomIn" | "zoomOut" => {
                let current = host.active().state.zoom;
                let zoom = match action {
                    "zoom" => request["zoom"].as_f64().unwrap_or(f64::NAN),
                    "zoomIn" => current + 0.1,
                    _ => current - 0.1,
                };
                self.set_state(owner, &page, |state| state.zoom = clamp_zoom(zoom));
                self.place(owner);
                self.publish(owner, &page, |_| {});
            }
            "viewport" => {
                let name = request["viewport"].as_str().unwrap_or_default();
                if viewport(name).is_none() {
                    return Err(invalid("Unknown preview viewport"));
                }
                let name = name.to_owned();
                self.set_state(owner, &page, |state| state.viewport = name);
                self.place(owner);
                self.publish(owner, &page, |_| {});
            }
            "clearProblems" => self.publish(owner, &page, |state| state.problems.clear()),
            "dismissNotice" => self.publish(owner, &page, |state| state.notice = None),
            "authAnswer" => {
                // The answer may come after the person switched tabs: it goes to the page whose prompt it answers.
                let id = request["id"].as_u64().unwrap_or_default();
                let asked = host
                    .pages
                    .iter()
                    .find(|page| {
                        page.state
                            .auth
                            .as_ref()
                            .is_some_and(|auth| auth["id"] == id)
                    })
                    .map(|page| page.id.clone());
                let credentials = match (request["username"].as_str(), request["password"].as_str())
                {
                    (Some(username), Some(password)) => {
                        Some((username.to_owned(), password.to_owned()))
                    }
                    _ => None,
                };
                if let Some(asked) = asked {
                    self.answer_auth(owner, &asked, id, credentials);
                }
            }
            "devtools" => {
                // Always the shown page's: with two pages open, only the one the person is looking at gets them.
                if request["open"] == true {
                    self.open_devtools(owner, &page)?;
                } else {
                    self.close_devtools(owner, &page);
                }
                self.place(owner);
                self.send(owner);
            }
            "load" => {
                self.stop_retry(owner, &page, false);
                let url = url.ok_or_else(|| invalid("Preview URL unavailable"))?;
                if kind == Kind::Web {
                    // An address the person types replaces whatever web visual the page showed.
                    if let Some(item) = self
                        .hosts
                        .get_mut(&owner)
                        .and_then(|host| host.page_mut(&page))
                    {
                        item.visual = None;
                    }
                    self.load_into(owner, &page, &url);
                } else {
                    // A visual's tab stays a visual: the address opens in a new web tab.
                    if tabs >= TAB_LIMIT {
                        return Err(invalid("Too many preview tabs"));
                    }
                    let opened = self.open_page(owner, Kind::Web, true, None)?;
                    self.load_into(owner, &opened, &url);
                }
            }
            "back" | "forward" | "reload" | "hardReload" | "stop" => {
                let mirror = self.mirror(wc);
                let op = match action {
                    "back" if mirror.can_go_back => "goBack",
                    "forward" if mirror.can_go_forward => "goForward",
                    "reload" => "reload",
                    "hardReload" => "reloadIgnoringCache",
                    "stop" => "stop",
                    _ => return Ok(()),
                };
                self.stop_retry(owner, &page, false);
                if let Some(wc) = wc {
                    self.driver
                        .post("wc.op", json!({"wcId":wc,"op":op,"args":{}}));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// A command's start: the owner's Preview (made on its first command), what the core says of its Momo tab, and a
    /// freed shown tab woken for anything done to it (what picks, opens or closes tabs, a hidden layout and a sign-in
    /// answer leave it freed).
    pub(super) fn begin(
        &mut self,
        owner: i64,
        action: &str,
        remote: bool,
    ) -> Result<(), WireError> {
        self.ensure(owner)?;
        let host = self.hosts.get_mut(&owner).expect("host");
        host.remote = remote;
        if host.active().freed.is_some() && memory::wake_for_command(action) {
            let active = host.active.clone();
            self.wake(owner, &active);
        }
        Ok(())
    }

    /// The owner's shown page for page work: woken if freed, loaded and not crashed.
    pub(super) fn working_page(
        &mut self,
        owner: i64,
        refusal: &str,
    ) -> Result<(String, u64), WireError> {
        let host = self.hosts.get(&owner).ok_or_else(|| invalid(refusal))?;
        if host.active().freed.is_some() {
            let active = host.active.clone();
            self.wake(owner, &active);
        }
        let page = self.hosts[&owner].active();
        match page.wc {
            Some(wc) if !page.state.url.is_empty() && !page.state.crashed => {
                Ok((page.id.clone(), wc))
            }
            _ => Err(invalid(refusal)),
        }
    }

    /// `pageTarget`: the page a PDF, a selection or a viewer's stream is of. `stream` answers null while a viewer's
    /// panel has not made its page yet.
    pub(super) fn page_target(&mut self, owner: i64, purpose: &str) -> Result<Value, WireError> {
        let streamed = |tabs: &Tabs| -> Result<(u64, PageState), WireError> {
            let page = tabs
                .hosts
                .get(&owner)
                .filter(|_| owner < 0)
                .map(Host::active)
                .filter(|page| page.stream.is_some())
                .ok_or_else(|| invalid("No streamed preview page"))?;
            Ok((
                page.wc.ok_or_else(|| invalid("No streamed preview page"))?,
                page.state.clone(),
            ))
        };
        let (wc, title) = match purpose {
            "stream" => {
                return match streamed(self) {
                    Ok((wc, _)) => Ok(json!({"page":wc,"title":""})),
                    Err(_) if owner < 0 => Ok(Value::Null),
                    Err(error) => Err(error),
                };
            }
            "savePdf" => {
                if owner <= 0 {
                    return Err(invalid("Invalid preview owner"));
                }
                let (_, wc) = self.working_page(owner, "No page to save")?;
                (wc, self.mirror(Some(wc)).title)
            }
            "streamCopy" => {
                let (wc, _) = streamed(self)?;
                (wc, self.mirror(Some(wc)).title)
            }
            "streamPdf" => {
                let (wc, state) = streamed(self)?;
                if state.url.is_empty() || state.crashed {
                    return Err(invalid("No page to save"));
                }
                (wc, self.mirror(Some(wc)).title)
            }
            _ => return Err(invalid("Invalid Preview page purpose")),
        };
        Ok(json!({"page":wc,"title":title}))
    }

    // --- the visuals main's `gui_visualize` reads ---

    /// The first page showing `visual` (a window's shown page first).
    pub(super) fn find_visual(&self, visual: &str) -> Option<(i64, String)> {
        self.hosts.values().find_map(|host| {
            std::iter::once(host.active())
                .chain(host.pages.iter())
                .find(|page| page.visual.as_ref().is_some_and(|shown| shown.id == visual))
                .map(|page| (host.owner, page.id.clone()))
        })
    }

    /// The visual-session page showing `version` of `visual` that is on screen; `loaded` also wants it settled.
    pub(super) fn on_screen_visual(
        &self,
        visual: &str,
        version: u64,
        loaded: bool,
    ) -> Option<(i64, String, u64)> {
        let (host, page) = self.hosts.values().find_map(|host| {
            host.pages
                .iter()
                .find(|page| {
                    page.kind == Kind::Visual
                        && page.wc.is_some()
                        && page
                            .visual
                            .as_ref()
                            .is_some_and(|shown| shown.id == visual && shown.version == version)
                })
                .map(|page| (host, page))
        })?;
        if !host.shown_now(&page.id) {
            return None;
        }
        let state = &page.state;
        if loaded
            && (state.url.is_empty() || state.loading || state.error.is_some() || state.crashed)
        {
            return None;
        }
        Some((host.owner, page.id.clone(), page.wc?))
    }

    pub(super) fn close_visual(&mut self, visual: &str) {
        let targets: Vec<(i64, String)> = self
            .hosts
            .values()
            .flat_map(|host| {
                host.pages
                    .iter()
                    .filter(|page| page.visual.as_ref().is_some_and(|shown| shown.id == visual))
                    .map(|page| (host.owner, page.id.clone()))
                    .collect::<Vec<_>>()
            })
            .collect();
        for (owner, page) in targets {
            self.remove_page(owner, &page);
        }
    }

    pub(super) fn inspect_visual(&self, visual: &str) -> Value {
        let Some((owner, page)) = self.find_visual(visual) else {
            return Value::Null;
        };
        let page = self.hosts[&owner].page(&page).expect("page");
        json!({"title":page.state.title,"url":page.state.url,"loading":page.state.loading,"problems":page.state.problems})
    }

    pub(super) fn flag_visual(&mut self, visual: &str, version: u64, problem: &Value) {
        if let Some((owner, page, _)) = self.on_screen_visual(visual, version, true) {
            let quiet = self.hosts[&owner]
                .page(&page)
                .is_some_and(|page| page.state.notice.is_none());
            if quiet {
                let problem = problem.clone();
                self.publish(owner, &page, |state| {
                    state.notice = Some(json!({"kind":"check","problem":problem}))
                });
            }
        }
    }

    /// Whether an agent or a debugger holds the page (C143: it could click for the person).
    pub(super) fn held(&self, owner: i64, page: &str) -> bool {
        let Some(host) = self.hosts.get(&owner) else {
            return false;
        };
        host.agent.as_ref().is_some_and(|agent| agent.page == page)
            || host
                .page(page)
                .and_then(|page| page.wc)
                .is_some_and(owned::held)
    }

    // --- Memory Saver ---

    /// Tell Memory Saver which of the owner's tabs are seen; a report that changes nothing is dropped.
    fn report_shown(&mut self, owner: i64) {
        let Some(host) = self.hosts.get(&owner) else {
            return;
        };
        let seen: Vec<(String, bool)> = host
            .pages
            .iter()
            .map(|page| (page.id.clone(), host.shown_now(&page.id)))
            .collect();
        let mut changed = false;
        for (id, visible) in seen {
            let previous = self.saver.handles.insert(id.clone(), (owner, visible));
            if previous.map(|(_, was)| was) != Some(visible) {
                self.saver.changes.push(json!({"kind":"shown","id":id,"visible":visible,"wall":self.driver.now() as i64}));
                changed = true;
            }
        }
        if changed {
            self.memory_step(None);
        }
    }

    fn memory_closed(&mut self, page: &str) {
        if self.saver.handles.remove(page).is_some() {
            self.saver
                .changes
                .push(json!({"kind":"closed","id":page,"wall":self.driver.now() as i64}));
            self.memory_step(None);
        }
    }

    pub(super) fn memory_change(&mut self, kind: &str) {
        self.saver
            .changes
            .push(json!({"kind":kind,"wall":self.driver.now() as i64}));
        self.memory_step(None);
    }

    pub(super) fn memory_configure(&mut self, enabled: bool, idle_ms: i64) {
        self.saver.enabled = enabled;
        self.saver.idle_ms = idle_ms;
        if !self.saver.handles.is_empty() {
            self.memory_step(None);
        }
    }

    pub(super) fn memory_sample(&mut self, pressure: Option<&str>) {
        if !self.saver.handles.is_empty() {
            self.memory_step(pressure);
        }
    }

    /// One turn of the rules: the checkpoint and the changes since in, the next deadline and the frees out.
    pub(super) fn memory_step(&mut self, trigger: Option<&str>) {
        let input = json!({
            "state": self.saver.state, "changes": std::mem::take(&mut self.saver.changes),
            "wall": self.driver.now() as i64, "enabled": self.saver.enabled, "idleMs": self.saver.idle_ms,
            "trigger": trigger,
        });
        let Ok(step) = serde_json::from_value::<memory::Step>(input) else {
            return;
        };
        let mut plan = step.run();
        self.saver.state = plan["state"].take();
        let token = self.token();
        self.saver.timer = token;
        if let Some(delay) = plan["delay"].as_i64() {
            self.driver.after(
                Duration::from_millis(delay.max(0).unsigned_abs()),
                Box::new(move |tabs: &mut Tabs| {
                    if tabs.saver.timer == token {
                        tabs.memory_step(Some("timer"));
                    }
                }),
            );
        }
        for free in plan["frees"].as_array().cloned().unwrap_or_default() {
            let id = free["id"].as_str().unwrap_or_default().to_owned();
            let ticket = free["ticket"].as_u64().unwrap_or_default();
            let urgent = free["urgent"] == true;
            super::spawn_free(self, id, ticket, urgent);
        }
    }

    pub(super) fn memory_settled(&mut self, ticket: u64, freed: bool) {
        self.saver.changes.push(
            json!({"kind":"settled","ticket":ticket,"freed":freed,"wall":self.driver.now() as i64}),
        );
        self.memory_step(None);
    }

    /// The hidden tab Memory Saver may free now: its owner, contents and what it knows without asking the page.
    pub(super) fn free_target(&self, page: &str) -> Option<(i64, u64, Value)> {
        let (owner, _) = *self.saver.handles.get(page)?;
        let host = self.hosts.get(&owner)?;
        let item = host.page(page)?;
        if item.freed.is_some() || host.shown_now(page) {
            return None;
        }
        let wc = item.wc?;
        let mirror = self.mirror(Some(wc));
        let gone = item.state.crashed;
        let facts = json!({
            "gone": gone,
            "loading": !gone && mirror.loading,
            "url": if gone { String::new() } else { mirror.url.clone() },
            "held": self.held(owner, page) || host.redial.as_deref() == Some(page) || item.visual.is_some()
                || item.auth.is_some(),
            "debugger": owned::held(wc),
            // Momo's docked DevTools inspect the page as Chromium's own would.
            "devtools": item.devtools.is_some() || mirror.devtools,
            // The Preview's sessions refuse every permission: no page can capture or notify.
            "capturing": false,
            "notifications": false,
            "backgroundActivity": item.background_activity,
        });
        Some((owner, wc, facts))
    }

    /// Install the page-world wrapper that counts the page's `AudioContext`s, once per page.
    pub(super) fn watch_web_audio(&mut self, owner: i64, page: &str) {
        let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        else {
            return;
        };
        let Some(wc) = item.wc.filter(|_| !item.web_audio) else {
            return;
        };
        item.web_audio = true;
        self.driver.post(
            "wc.cdp.send",
            json!({"wcId":wc,"method":"Page.addScriptToEvaluateOnNewDocument","params":{"source":WEB_AUDIO_WRAPPER}}),
        );
    }

    /// Free the hidden tab: its page goes, the tab keeps its state and the address to load again.
    pub(super) fn free(&mut self, owner: i64, page: &str, wc: u64) -> bool {
        let Some(host) = self.hosts.get(&owner) else {
            return false;
        };
        let Some(item) = host.page(page) else {
            return false;
        };
        let mirror = self.mirror(Some(wc));
        if item.wc != Some(wc) || item.freed.is_some() || host.shown_now(page) || mirror.loading {
            return false;
        }
        self.stop_retry(owner, page, false);
        let url = if mirror.url.is_empty() {
            self.hosts[&owner]
                .page(page)
                .expect("page")
                .state
                .url
                .clone()
        } else {
            mirror.url
        };
        self.release_page(owner, page);
        let item = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
            .expect("page");
        item.wc = None;
        item.surface = None;
        item.stream = None;
        item.find = None;
        item.hovering = false;
        item.freed = Some(url.clone());
        item.state.url = url;
        item.state.loading = false;
        item.state.hover_url = String::new();
        item.state.notice = None;
        self.send(owner);
        true
    }

    pub(super) fn set_find(&mut self, owner: i64, page: &str, find: Option<(String, i64)>) {
        if let Some(item) = self
            .hosts
            .get_mut(&owner)
            .and_then(|host| host.page_mut(page))
        {
            item.find = find;
        }
    }
}

pub(super) fn invalid(message: &str) -> WireError {
    WireError::new("invalid", message)
}

fn new_id() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("random tab id");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// The `PreviewPageRequest` `raw` names, checked as main's schema checked it; None when malformed.
pub(super) fn page_request(raw: &Value) -> Option<(&str, Vec<Value>)> {
    let selector = |value: &Value| {
        value
            .as_str()
            .filter(|text| !text.is_empty() && text.chars().count() <= 2000)
            .map(|text| json!(text))
    };
    let action = raw["action"].as_str()?;
    let args = match action {
        "pick" | "region" | "cancel" | "tweaks" | "clearVariables" | "findStop" => Vec::new(),
        "parent" | "highlight" => vec![selector(&raw["selector"])?],
        "pins" => {
            let pins = raw["pins"].as_array().filter(|pins| pins.len() <= 100)?;
            let mut checked = Vec::with_capacity(pins.len());
            for pin in pins {
                let n = pin["n"]
                    .as_f64()
                    .filter(|n| n.fract() == 0.0 && *n >= 1.0)?;
                checked.push(json!({"n": n as i64, "selector": selector(&pin["selector"])?}));
            }
            vec![json!(checked)]
        }
        "setVariable" => {
            let name = raw["name"].as_str().filter(|name| {
                name.len() > 2
                    && name.starts_with("--")
                    && name[2..]
                        .chars()
                        .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '-')
            })?;
            let value = raw["value"]
                .as_str()
                .filter(|value| value.chars().count() <= 500)?;
            vec![json!(name), json!(value)]
        }
        "find" => {
            let query = raw["query"]
                .as_str()
                .filter(|query| query.chars().count() <= 500)?;
            let step = raw["step"]
                .as_i64()
                .filter(|step| (-1..=1).contains(step))?;
            vec![json!(query), json!(step)]
        }
        _ => return None,
    };
    Some((action, args))
}
