use crate::page_push::Outbox;
use crate::page_watch::{Activity, Step, Watch};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub win: Option<u64>,
    pub wc: u64,
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    App,
    PreviewView { view: u64, parent: Option<u64> },
    PreviewOffscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageState {
    Live,
    Closing,
}

pub struct Page {
    pub state: PageState,
    pub kind: Kind,
    pub identity: Identity,
    pub label: String,
    pub url: String,
    // The last URL stays available for diagnostics after the renderer exits.
    document_started: bool,
    pub title: String,
    pub loading: bool,
    pub zoom: f64,
    outbox: Outbox,
    pub(super) chrome_key: Option<String>,
    /// The responsiveness watch of an app window's page (page_watch); a Preview page has none.
    pub watch: Option<Watch>,
}

impl Page {
    fn live_app(&self) -> bool {
        self.state == PageState::Live && self.kind == Kind::App
    }
}

/// The first window, view and contents id the shell gives its own pages (the Preview's tab table,
/// `preview/tabs`). Node's ids count up from 1 and stay below it; both stay JavaScript-safe integers.
pub const NATIVE_IDS: u64 = 1 << 40;

#[derive(Default)]
pub struct Registry {
    pages: HashMap<u64, Page>,
    reserved_apps: HashSet<(u64, u64)>,
    last_win: u64,
    last_wc: u64,
    last_view: u64,
    /// The shell's own ids handed out so far (offsets above `NATIVE_IDS`).
    last_native: u64,
}

impl Registry {
    #[cfg(feature = "test-automation")]
    pub fn test_pages(&self) -> serde_json::Value {
        let mut pages = self
            .pages
            .values()
            .filter(|p| p.live_app() || self.is_preview(p.identity.wc))
            .collect::<Vec<_>>();
        pages.sort_by_key(|p| p.identity.wc);
        serde_json::Value::Array(pages.iter().map(|p|serde_json::json!({"id":p.identity.win,"wcId":p.identity.wc,"preview":!p.live_app(),"title":p.title,"url":p.url,"loading":p.loading,"zoom":p.zoom})).collect())
    }
    /// A fresh pair of ids for a page the shell makes itself: the view's or window's, and its contents'. Never one Node
    /// gives, never one given before.
    pub fn native_ids(&mut self) -> (u64, u64) {
        self.last_native += 1;
        let owner = NATIVE_IDS + self.last_native;
        self.last_native += 1;
        (owner, NATIVE_IDS + self.last_native)
    }

    fn node_ids(
        &mut self,
        owner: u64,
        wc: u64,
        last_owner: fn(&mut Self) -> &mut u64,
    ) -> Result<(), &'static str> {
        // The shell's own ids come from `native_ids`, which never repeats one.
        if owner >= NATIVE_IDS && wc >= NATIVE_IDS {
            return if self.pages.contains_key(&wc) {
                Err("native webContents ID reused")
            } else {
                Ok(())
            };
        }
        if owner == 0
            || wc == 0
            || owner >= NATIVE_IDS
            || wc >= NATIVE_IDS
            || owner <= *last_owner(self)
            || wc <= self.last_wc
        {
            return Err("Node window and webContents IDs must increase and never be reused");
        }
        *last_owner(self) = owner;
        self.last_wc = wc;
        Ok(())
    }

    pub fn create(&mut self, win: u64, wc: u64) -> Result<String, &'static str> {
        self.allocate_window_ids(win, wc)?;
        Ok(self.insert_window(win, wc, Kind::App))
    }

    /// The shim reserves ids on its ordered host connection. A later Preview or app window may be
    /// installed before the core asks the UI thread to finish this one.
    pub fn reserve_app(&mut self, win: u64, wc: u64) -> Result<(), &'static str> {
        self.allocate_window_ids(win, wc)?;
        self.reserved_apps.insert((win, wc));
        Ok(())
    }

    pub fn abandon_reservation(&mut self, win: u64, wc: u64) {
        self.reserved_apps.remove(&(win, wc));
    }

    pub fn create_reserved(&mut self, win: u64, wc: u64) -> Result<String, &'static str> {
        if !self.reserved_apps.remove(&(win, wc)) {
            return Err("desktop window creation was withdrawn");
        }
        Ok(self.insert_window(win, wc, Kind::App))
    }

    pub fn create_offscreen(&mut self, win: u64, wc: u64) -> Result<String, &'static str> {
        self.allocate_window_ids(win, wc)?;
        Ok(self.insert_window(win, wc, Kind::PreviewOffscreen))
    }
    fn allocate_window_ids(&mut self, win: u64, wc: u64) -> Result<(), &'static str> {
        self.node_ids(win, wc, |registry| &mut registry.last_win)
    }
    fn insert_window(&mut self, win: u64, wc: u64, kind: Kind) -> String {
        let label = format!("node-window-{win}-page-{wc}");
        self.pages.insert(
            wc,
            Page {
                state: PageState::Live,
                kind,
                identity: Identity {
                    win: Some(win),
                    wc,
                    generation: 0,
                },
                label: label.clone(),
                url: "about:blank".into(),
                document_started: false,
                title: String::new(),
                loading: false,
                zoom: 1.0,
                outbox: Outbox::default(),
                chrome_key: None,
                watch: (kind == Kind::App).then(Watch::default),
            },
        );
        label
    }

    pub fn create_view(&mut self, view: u64, wc: u64) -> Result<String, &'static str> {
        self.node_ids(view, wc, |registry| &mut registry.last_view)
            .map_err(|_| "Node view and webContents IDs must increase and never be reused")?;
        let label = format!("node-view-{view}-page-{wc}");
        self.pages.insert(
            wc,
            Page {
                state: PageState::Live,
                kind: Kind::PreviewView { view, parent: None },
                identity: Identity {
                    win: None,
                    wc,
                    generation: 0,
                },
                label: label.clone(),
                url: "about:blank".into(),
                document_started: false,
                title: String::new(),
                loading: false,
                zoom: 1.0,
                outbox: Outbox::default(),
                chrome_key: None,
                watch: None,
            },
        );
        Ok(label)
    }
    pub fn by_view(&self, view: u64) -> Option<&Page> {
        self.pages
            .values()
            .find(|page| matches!(page.kind, Kind::PreviewView { view: id, .. } if id == view))
    }
    pub fn is_preview(&self, wc: u64) -> bool {
        self.page(wc).is_some_and(|page| page.kind != Kind::App)
    }
    pub fn page(&self, wc: u64) -> Option<&Page> {
        self.pages.get(&wc)
    }
    pub fn page_mut(&mut self, wc: u64) -> Option<&mut Page> {
        self.pages.get_mut(&wc)
    }
    pub fn by_window(&self, win: u64) -> Option<&Page> {
        self.pages.values().find(|p| p.identity.win == Some(win))
    }
    pub fn by_label(&self, label: &str) -> Option<&Page> {
        self.pages
            .values()
            .find(|p| p.live_app() && p.label == label)
    }
    /// Use only native navigation events and the WebView label. A new generation cannot
    /// borrow the previous document's URL between process loss and the next load.
    pub fn trusted_page(&self, label: &str) -> Option<&Page> {
        self.by_label(label)
            .filter(|p| p.document_started && trusted_url(&p.url))
    }
    pub fn app_document(&self, wc: u64) -> Option<Identity> {
        self.page(wc).filter(|p| p.live_app()).map(|p| p.identity)
    }
    pub fn app_documents(&self) -> impl Iterator<Item = Identity> + '_ {
        self.pages
            .values()
            .filter(|p| p.live_app())
            .map(|p| p.identity)
    }
    pub(super) fn outbox(&mut self, id: Identity) -> Option<&mut Outbox> {
        self.page_mut(id.wc)
            .filter(|p| p.live_app() && p.identity == id)
            .map(|p| &mut p.outbox)
    }
    pub fn current(&self, id: Identity) -> bool {
        self.page(id.wc)
            .is_some_and(|p| p.state == PageState::Live && p.identity == id)
    }
    pub fn navigate(&mut self, wc: u64, url: String) -> Option<Identity> {
        let identity = self.invalidate(wc)?;
        let page = self.pages.get_mut(&wc)?;
        page.url = url;
        page.document_started = true;
        page.loading = true;
        if let Some(watch) = &mut page.watch {
            watch.document_started();
        }
        Some(identity)
    }
    pub fn invalidate(&mut self, wc: u64) -> Option<Identity> {
        let page = self
            .pages
            .get_mut(&wc)
            .filter(|page| page.state == PageState::Live)?;
        page.identity.generation = page.identity.generation.checked_add(1)?;
        page.document_started = false;
        page.outbox = Outbox::default();
        Some(page.identity)
    }

    /// The initial blank has no generation. A later blank (e.g. migration recovery)
    /// replaces the previous document even though it starts no app load.
    pub fn blank(&mut self, wc: u64) {
        if self.page(wc).is_some_and(|page| page.document_started) {
            self.invalidate(wc);
            if let Some(page) = self.page_mut(wc) {
                page.url = "about:blank".into();
                page.loading = false;
            }
        }
    }
    /// The content process of an app page ended: its document is gone (its callbacks are stale, pushes queue for the
    /// next document's `ready`), nothing loads, and the watch rests until a document starts. The flag says the host
    /// ended the process itself.
    pub fn process_gone(&mut self, wc: u64) -> Option<(Identity, bool)> {
        self.watched(wc)?;
        let identity = self.invalidate(wc)?;
        let page = self.pages.get_mut(&wc)?;
        page.loading = false;
        let killed = page.watch.as_mut().is_some_and(Watch::process_gone);
        Some((identity, killed))
    }
    /// A live app page's watch.
    pub fn watched(&mut self, wc: u64) -> Option<(Identity, &mut Watch)> {
        let page = self
            .pages
            .get_mut(&wc)
            .filter(|page| page.state == PageState::Live)?;
        Some((page.identity, page.watch.as_mut()?))
    }
    /// The live app pages the watch covers, by their webview labels.
    pub fn watched_labels(&self) -> Vec<(u64, String)> {
        self.pages
            .values()
            .filter(|page| page.state == PageState::Live && page.watch.is_some())
            .map(|page| (page.identity.wc, page.label.clone()))
            .collect()
    }
    /// One periodic turn or visibility change. Only the live document can start an outbox probe.
    pub fn watch_turn(
        &mut self,
        wc: u64,
        step: Duration,
        activity: Activity,
    ) -> Option<(Identity, Step)> {
        let page = self.pages.get_mut(&wc).filter(|page| page.live_app())?;
        let activity = if page.loading && activity == Activity::Settled {
            Activity::Loading
        } else {
            activity
        };
        let step = page.watch.as_mut()?.turn(step, activity)?;
        if let Step::Probe(probe) = step {
            page.outbox.probe_started(probe, std::time::Instant::now());
        }
        Some((page.identity, step))
    }
    pub fn set_parent(&mut self, wc: u64, parent: Option<u64>) -> Result<(), &'static str> {
        if parent.is_some_and(|win| {
            !self
                .by_window(win)
                .is_some_and(|page| page.kind == Kind::App && page.state == PageState::Live)
        }) {
            return Err("native Preview parent must be a live app window");
        }
        let page = self
            .pages
            .get_mut(&wc)
            .filter(|page| page.state == PageState::Live)
            .ok_or("Preview view ended")?;
        let Kind::PreviewView { parent: owner, .. } = &mut page.kind else {
            return Err("page is not a native view");
        };
        *owner = parent;
        Ok(())
    }
    pub fn children(&self, win: u64) -> Vec<u64> {
        self.pages
            .values()
            .filter(
                |page| matches!(page.kind,Kind::PreviewView{parent:Some(parent),..}if parent==win),
            )
            .map(|page| page.identity.wc)
            .collect()
    }
    pub fn begin_close(&mut self, wc: u64) -> Option<Identity> {
        let page = self.pages.get_mut(&wc)?;
        page.state = PageState::Closing;
        page.outbox = Outbox::default();
        Some(page.identity)
    }
    pub fn remove(&mut self, wc: u64) -> Option<Page> {
        self.pages.remove(&wc)
    }
}

/// The Vite dev server's origin `bun run dev` (scripts/dev.ts) loads the app page from; set only in a checkout's run.
static DEV_ORIGIN: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub(super) fn dev_server_origin() -> Option<&'static str> {
    DEV_ORIGIN.get().map(String::as_str)
}

/// `ELECTRON_RENDERER_URL` as the dev server's origin: `http` on a loopback host with an explicit port, nothing else.
pub fn dev_origin(renderer_url: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(renderer_url).ok()?;
    let loopback = match parsed.host()? {
        url::Host::Domain(name) => name == "localhost",
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    if parsed.scheme() != "http"
        || !loopback
        || parsed.port().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    url::Url::parse(&parsed.origin().ascii_serialization()).ok()
}

/// Trusts the dev server's pages as the app's own for the rest of this run.
pub fn allow_dev_origin(origin: &url::Url) {
    let _ = DEV_ORIGIN.set(origin.origin().ascii_serialization());
}

pub fn trusted_url(url: &str) -> bool {
    trusted_under(url, dev_server_origin())
}

/// The plugin editor's frame itself (`assets::PLUGIN_FRAME_FILE` at a trusted origin's root, with no query or
/// fragment): the one subframe the page loads. macOS WKWebView asks the navigation gate about subframes too, and
/// Node's `will-navigate` (main-frame only in Electron) would cancel it before `assets::serve` is reached.
pub fn plugin_frame_url(url: &str) -> bool {
    plugin_frame_under(url, dev_server_origin())
}

fn plugin_frame_under(url: &str, dev_origin: Option<&str>) -> bool {
    url.strip_suffix(crate::assets::PLUGIN_FRAME_FILE)
        .and_then(|rest| rest.strip_suffix('/'))
        .is_some_and(|origin| {
            origin == "app://momo"
                || (cfg!(windows) && origin == "http://app.localhost")
                || dev_origin == Some(origin)
        })
        && trusted_under(url, dev_origin)
}

fn trusted_under(url: &str, dev_origin: Option<&str>) -> bool {
    // Parse the authority, not a prefix such as app://momo.attacker/.
    let base = url.split(['?', '#']).next().unwrap_or(url);
    base == "app://momo"
        || base.starts_with("app://momo/")
        || (cfg!(windows)
            && (base == "http://app.localhost" || base.starts_with("http://app.localhost/")))
        || dev_origin.is_some_and(|origin| {
            base.strip_prefix(origin)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `seconds` one-second turns of the watch ask of the host, by page.
    fn watch_turns(registry: &mut Registry, seconds: u64, inspected: &[u64]) -> Vec<(u64, Step)> {
        let mut result = Vec::new();
        for _ in 0..seconds {
            for (wc, _) in registry.watched_labels() {
                let activity = if inspected.contains(&wc) {
                    Activity::Inspected
                } else {
                    Activity::Settled
                };
                if let Some((identity, step)) =
                    registry.watch_turn(wc, Duration::from_secs(1), activity)
                {
                    result.push((identity.wc, step));
                }
            }
        }
        result
    }
    fn load(registry: &mut Registry, wc: u64) {
        registry
            .navigate(wc, "app://momo/index.html".into())
            .unwrap();
        registry.page_mut(wc).unwrap().loading = false;
    }

    #[test]
    fn the_shells_own_pages_take_ids_node_never_reaches_and_leave_nodes_order_alone() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        let (view, wc) = registry.native_ids();
        assert!(view >= NATIVE_IDS && wc >= NATIVE_IDS && view != wc);
        registry.create_view(view, wc).unwrap();
        let (win, page) = registry.native_ids();
        registry.create_offscreen(win, page).unwrap();
        // A native id is never taken twice, and Node's next ids still only need to follow its own.
        assert!(registry.create_view(view, wc).is_err());
        registry.create_view(2, 2).unwrap();
        assert!(registry.create_view(3, 2).is_err());
        // Node never names an id in the shell's range.
        assert!(registry.create_view(NATIVE_IDS + 100, 4).is_err());
    }

    #[test]
    fn reserved_windows_can_finish_out_of_order_and_withdrawn_ids_stay_spent() {
        let mut registry = Registry::default();
        registry.reserve_app(1, 1).unwrap();
        registry.reserve_app(2, 2).unwrap();
        registry.create_view(1, 3).unwrap();
        registry.create_offscreen(3, 4).unwrap();
        assert!(registry.app_documents().next().is_none());
        registry.abandon_reservation(1, 1);
        assert!(registry.create_reserved(1, 1).is_err());
        assert!(registry.create(1, 1).is_err());
        registry.create_reserved(2, 2).unwrap();
        assert!(registry.app_document(2).is_some());
        assert!(registry.create_reserved(2, 2).is_err());
    }

    #[test]
    fn page_watch_asks_loaded_app_pages_only() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        registry.create_view(1, 2).unwrap();
        registry.create_offscreen(2, 3).unwrap();
        registry.create(3, 4).unwrap();
        registry.create(4, 5).unwrap();
        for wc in [1, 2, 3] {
            load(&mut registry, wc);
        }
        registry
            .navigate(5, "app://momo/index.html".into())
            .unwrap();
        assert_eq!(watch_turns(&mut registry, 5, &[]), [(1, Step::Probe(1))]);
        assert!(registry.watched(2).is_none());
        assert!(registry.watched(3).is_none());
    }
    #[test]
    fn page_watch_leaves_an_inspected_page_alone() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        load(&mut registry, 1);
        assert_eq!(watch_turns(&mut registry, 60, &[1]), []);
        assert_eq!(watch_turns(&mut registry, 1, &[]), [(1, Step::Probe(1))]);
    }
    #[test]
    fn page_watch_ends_with_its_page() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        load(&mut registry, 1);
        assert_eq!(watch_turns(&mut registry, 5, &[]), [(1, Step::Probe(1))]);
        registry.begin_close(1);
        assert_eq!(watch_turns(&mut registry, 60, &[]), []);
        assert!(registry.watched(1).is_none());
        assert!(registry.process_gone(1).is_none());
        registry.remove(1);
        assert_eq!(watch_turns(&mut registry, 60, &[]), []);
        assert!(registry.watched(1).is_none());
    }
    #[test]
    fn page_watch_a_gone_content_process_ends_its_document_until_the_reload() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        registry.create_view(1, 2).unwrap();
        let old = registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        let (gone, killed) = registry.process_gone(1).unwrap();
        assert!(!killed);
        assert!(!registry.current(old));
        assert!(registry.current(gone));
        assert!(!registry.page(1).unwrap().loading);
        assert_eq!(watch_turns(&mut registry, 60, &[]), []);
        assert!(registry.process_gone(2).is_none());

        load(&mut registry, 1);
        assert_eq!(watch_turns(&mut registry, 5, &[]), [(1, Step::Probe(1))]);
        registry.watched(1).unwrap().1.killing(true);
        assert!(registry.process_gone(1).unwrap().1);
    }
    #[test]
    fn closed_ids_and_failed_creates_cannot_be_reused() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        registry.remove(1);
        assert!(registry.create(1, 2).is_err());
        assert!(registry.create(2, 1).is_err());
        assert!(registry.create(2, 2).is_ok());
    }
    #[test]
    fn only_a_live_app_document_can_authorize_ipc_or_media() {
        let mut registry = Registry::default();
        let label = registry.create(1, 1).unwrap();
        assert!(registry.trusted_page(&label).is_none());
        let preview = registry.create_offscreen(2, 2).unwrap();
        registry
            .navigate(2, "app://momo/index.html".into())
            .unwrap();
        assert!(registry.trusted_page(&preview).is_none());
        let original = registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        assert_eq!(registry.trusted_page(&label).unwrap().identity, original);
        registry.process_gone(1).unwrap();
        assert!(registry.trusted_page(&label).is_none());
        for url in [
            "about:blank",
            "https://example.invalid/",
            "app://momo.attacker/",
        ] {
            registry.navigate(1, url.into()).unwrap();
            assert!(registry.trusted_page(&label).is_none());
        }
        let next = registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        assert_ne!(original, registry.trusted_page(&label).unwrap().identity);
        assert_eq!(registry.trusted_page(&label).unwrap().identity, next);
        registry.blank(1);
        assert!(!registry.current(next));
        assert!(registry.trusted_page(&label).is_none());
        registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        registry.begin_close(1);
        assert!(registry.trusted_page(&label).is_none());
    }

    #[test]
    fn navigation_invalidates_original_callback_identity() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        let old = registry
            .navigate(1, "app://momo/index.html".into())
            .unwrap();
        let new = registry
            .navigate(1, "app://momo/index.html?next".into())
            .unwrap();
        assert!(!registry.current(old));
        assert!(registry.current(new));
        registry.remove(1);
        assert!(!registry.current(new));
    }
    #[test]
    fn preview_and_app_share_non_reused_contents_ids_without_fake_window_owners() {
        let mut registry = Registry::default();
        registry.create(1, 1).unwrap();
        let label = registry.create_view(1, 2).unwrap();
        assert_eq!(registry.page(2).unwrap().identity.win, None);
        assert!(registry.by_label(&label).is_none());
        assert_eq!(registry.by_view(1).unwrap().identity.wc, 2);
        assert!(registry.create_offscreen(2, 2).is_err());
        registry.create_offscreen(2, 3).unwrap();
        assert_eq!(registry.by_window(2).unwrap().kind, Kind::PreviewOffscreen);
        let identity = registry
            .navigate(2, "https://example.invalid".into())
            .unwrap();
        registry.remove(2);
        assert!(!registry.current(identity));
        assert!(registry.create_view(1, 4).is_err());
        assert!(registry.create(3, 3).is_err());
        registry.create(3, 4).unwrap();
    }
    #[test]
    fn app_origin_lookalikes_are_denied() {
        assert!(trusted_url("app://momo/index.html?x=1"));
        assert_eq!(
            trusted_url("http://app.localhost/index.html"),
            cfg!(windows)
        );
        for url in [
            "app://momo.attacker/",
            "app://momo@attacker/",
            "https://momo/",
            "file:///index.html",
            "app://momo:80/",
            "http://app.localhost.attacker/",
            "http://app.localhost@attacker/",
            "http://app.localhost:80/",
        ] {
            assert!(!trusted_url(url), "{url}");
        }
    }
    #[test]
    fn only_a_loopback_http_origin_with_a_port_is_a_dev_server() {
        assert_eq!(
            dev_origin("http://localhost:5173").unwrap().as_str(),
            "http://localhost:5173/"
        );
        assert_eq!(
            dev_origin("http://127.0.0.1:5174/index.html?x=1")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:5174/"
        );
        assert!(dev_origin("http://[::1]:5173").is_some());
        for url in [
            "https://localhost:5173",
            "http://localhost",
            "http://example.com:5173",
            "http://localhost.attacker:5173",
            "http://user@localhost:5173",
            "app://momo/",
            "not a url",
        ] {
            assert!(dev_origin(url).is_none(), "{url}");
        }
    }
    #[test]
    fn the_dev_origin_is_trusted_only_when_set_and_only_itself() {
        let origin = "http://localhost:5173";
        assert!(!trusted_under("http://localhost:5173/", None));
        assert!(trusted_under("http://localhost:5173/?slot=0", Some(origin)));
        assert!(trusted_under("http://localhost:5173", Some(origin)));
        assert!(trusted_under("app://momo/index.html", Some(origin)));
        for url in [
            "http://localhost:51730/",
            "http://localhost:5173@attacker/",
            "http://localhost:5173.attacker/",
            "http://127.0.0.1:5173/",
            "https://localhost:5173/",
        ] {
            assert!(!trusted_under(url, Some(origin)), "{url}");
        }
    }
    #[test]
    fn only_the_exact_plugin_frame_at_a_trusted_origin_skips_will_navigate() {
        let origin = "http://localhost:5173";
        assert!(plugin_frame_under("app://momo/plugin-frame.html", None));
        assert!(plugin_frame_under(
            "http://localhost:5173/plugin-frame.html",
            Some(origin)
        ));
        assert_eq!(
            plugin_frame_under("http://app.localhost/plugin-frame.html", None),
            cfg!(windows)
        );
        for url in [
            "app://momo/plugin-frame.html?x=1",
            "app://momo/plugin-frame.html?",
            "app://momo/plugin-frame.html#h",
            "app://momo/plugin-frame.html?x=/plugin-frame.html",
            "app://momo/other.html",
            "app://momo/sub/plugin-frame.html",
            "app://momo//plugin-frame.html",
            "app://momo/",
            "app://momo.attacker/plugin-frame.html",
            "https://example.com/plugin-frame.html",
            "https://evil.example/plugin-frame.html",
            "http://localhost:5173/plugin-frame.html",
            "http://localhost:51730/plugin-frame.html",
            "http://app.localhost/plugin-frame.html?x=1",
            "about:blank",
        ] {
            let dev = url.starts_with("http://localhost:51730").then_some(origin);
            assert!(!plugin_frame_under(url, dev), "{url}");
        }
    }
}
