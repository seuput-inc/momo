//! The tab table's rules against a recording driver: what it asks of the shell's pages, what it tells the owner.

use super::driver::{App, Driver, Job, Reply};
use super::table::{TAB_LIMIT, Tabs, loopback_url, preview_url, visual_destination};
use super::{core_asks, saver_policy};
use crate::registry::Identity;
use crate::wire::WireError;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP: i64 = 5;
const VIEWER: i64 = -2;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(String, Value)>>,
    pushes: Mutex<Vec<(i64, Value)>>,
    jobs: Mutex<Vec<(Duration, Job)>>,
    ids: AtomicU64,
    now: Mutex<f64>,
    no_browser: AtomicBool,
}

impl Fake {
    fn calls(&self, method: &str) -> Vec<Value> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params.clone())
            .collect()
    }
    fn ops(&self, op: &str) -> Vec<Value> {
        let calls = self.calls.lock().unwrap();
        calls
            .iter()
            .filter(|(_, params)| params["op"] == op)
            .map(|(_, params)| params.clone())
            .collect()
    }
    fn last_push(&self, owner: i64) -> Value {
        let pushes = self.pushes.lock().unwrap();
        pushes
            .iter()
            .rev()
            .find(|(to, _)| *to == owner)
            .map(|(_, state)| state.clone())
            .expect("a push")
    }
    fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }
    fn run_jobs(&self, tabs: &mut Tabs) {
        let jobs: Vec<_> = self.jobs.lock().unwrap().drain(..).collect();
        for (_, job) in jobs {
            job(tabs);
        }
    }
}

impl Driver for Fake {
    fn call(&self, method: &str, params: Value) -> Reply {
        self.calls.lock().unwrap().push((method.to_owned(), params));
        Box::pin(async { Ok(Value::Null) })
    }
    fn ids(&self) -> (u64, u64) {
        let first = self.ids.fetch_add(2, Ordering::Relaxed) + 100;
        (first, first + 1)
    }
    fn after(&self, delay: Duration, job: Job) {
        self.jobs.lock().unwrap().push((delay, job));
    }
    fn spawn(&self, _work: Pin<Box<dyn Future<Output = ()> + Send>>) {}
    fn push(&self, owner: i64, state: Value) {
        self.pushes.lock().unwrap().push((owner, state));
    }
    fn core(&self, _method: &'static str, _params: Value) -> Reply {
        Box::pin(async { Err(WireError::new("gone", "no core")) })
    }
    fn core_push(&self, _method: &'static str, _params: Value) {}
    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }
    fn app(&self, renderer: u64) -> Option<App> {
        (renderer == APP as u64).then_some(App {
            win: 1,
            identity: Identity {
                win: Some(1),
                wc: renderer,
                generation: 1,
            },
        })
    }
    fn current(&self, _app: &App) -> bool {
        true
    }
    fn host_scale(&self) -> Reply {
        Box::pin(async { Ok(json!(2.0)) })
    }
    fn browser(&self) -> Result<(), WireError> {
        if self.no_browser.load(Ordering::Relaxed) {
            return Err(WireError::new("browser-missing", "no browser"));
        }
        Ok(())
    }
}

fn table() -> (Arc<Fake>, Tabs) {
    let fake = Arc::new(Fake::default());
    *fake.now.lock().unwrap() = 1_000_000.0;
    let tabs = Tabs::new(Arc::clone(&fake) as Arc<dyn Driver>);
    (fake, tabs)
}

fn command(
    tabs: &mut Tabs,
    owner: i64,
    request: Value,
    url: Option<&str>,
) -> Result<(), WireError> {
    tabs.begin(owner, request["action"].as_str().unwrap(), false)?;
    tabs.command(owner, &request, url.map(str::to_owned))
}

fn shown_wc(tabs: &Tabs, owner: i64) -> u64 {
    tabs.hosts[&owner].active().wc.unwrap()
}

#[test]
fn without_a_browser_no_preview_is_made_until_one_is_installed() {
    let (fake, mut tabs) = table();
    fake.no_browser.store(true, Ordering::Relaxed);
    let layout = json!({"action":"layout","bounds":{"x":10,"y":20,"width":400,"height":300},"visible":true,"dpr":2});
    for owner in [APP, VIEWER] {
        let error = command(&mut tabs, owner, layout.clone(), None).unwrap_err();
        assert_eq!(error.code, "browser-missing");
    }
    assert!(tabs.hosts.is_empty());
    assert!(fake.calls.lock().unwrap().is_empty());
    // "Try again" after the install: the same command makes the Preview.
    fake.no_browser.store(false, Ordering::Relaxed);
    command(&mut tabs, APP, layout, None).unwrap();
    assert_eq!(fake.calls("session.create").len(), 2);
    assert_eq!(fake.calls("view.create").len(), 1);
    assert_eq!(fake.last_push(APP)["error"], Value::Null);
}

#[test]
fn an_app_windows_first_command_makes_its_sessions_and_a_hidden_view_in_its_window() {
    let (fake, mut tabs) = table();
    let layout = json!({"action":"layout","bounds":{"x":10,"y":20,"width":400,"height":300},"visible":true,"dpr":2});
    command(&mut tabs, APP, layout, None).unwrap();
    let created: Vec<Value> = fake
        .calls("session.create")
        .into_iter()
        .map(|p| p["partition"].clone())
        .collect();
    assert_eq!(created, [json!("preview-1"), json!("preview-visual-1")]);
    assert_eq!(fake.ops("setProxy")[0]["partition"], "preview-visual-1");
    assert_eq!(
        fake.ops("handleScheme")[0]["args"],
        json!({"scheme":"omp-visual"})
    );
    let view = &fake.calls("view.create")[0];
    assert_eq!(view["webPreferences"]["previewPanel"], "web");
    assert_eq!(view["webPreferences"]["session"], "preview-1");
    assert_eq!(fake.ops("attach")[0]["args"], json!({"winId":1}));
    // The view is placed where the panel is and shown; the state says one tab.
    let bounds = fake.ops("setBounds").last().unwrap()["args"]["bounds"].clone();
    assert_eq!(
        bounds,
        json!({"x":10.0,"y":20.0,"width":400.0,"height":300.0})
    );
    assert_eq!(
        fake.ops("setVisible").last().unwrap()["args"],
        json!({"visible":true})
    );
    let state = tabs.window_state(APP);
    assert_eq!(state["tabs"].as_array().unwrap().len(), 1);
    assert_eq!(state["activeTab"], tabs.hosts[&APP].active);
    // Memory Saver hears the shown tab.
    assert_eq!(tabs.saver.handles[&tabs.hosts[&APP].active], (APP, true));
}

#[test]
fn a_load_shows_the_address_and_a_pdf_names_the_loaded_page() {
    let (fake, mut tabs) = table();
    command(&mut tabs, APP, json!({"action":"reload"}), None).unwrap();
    assert_eq!(
        tabs.page_target(APP, "savePdf").unwrap_err().message,
        "No page to save"
    );
    command(
        &mut tabs,
        APP,
        json!({"action":"load","url":"https://example.com/"}),
        Some("https://example.com/"),
    )
    .unwrap();
    let wc = shown_wc(&tabs, APP);
    assert_eq!(
        fake.ops("loadURL").last().unwrap(),
        &json!({"wcId":wc,"op":"loadURL","args":{"url":"https://example.com/"}})
    );
    assert_eq!(fake.last_push(APP)["url"], "https://example.com/");
    tabs.on_state(wc, &json!({"wcId":wc,"title":"Example","loading":false}));
    assert_eq!(
        tabs.page_target(APP, "savePdf").unwrap(),
        json!({"page":wc,"title":"Example"})
    );
    // A refused address never loads.
    let error = command(
        &mut tabs,
        APP,
        json!({"action":"load","url":"file:///etc"}),
        None,
    )
    .unwrap_err();
    assert_eq!(error.message, "Preview URL unavailable");
    // An app window has no stream.
    assert!(tabs.page_target(APP, "stream").is_err());
}

#[test]
fn takeover_invalidates_an_in_flight_start_even_before_the_first_page() {
    let (_, mut tabs) = table();
    let mut request =
        json!({"tabId":"chat","pageId":tabs.hosts.get(&APP).map_or("",|h|h.active.as_str())});
    request["permit"] = tabs.prepare_agent(APP, &request).unwrap()["agentPermit"].clone();
    tabs.stop_agent(APP);
    assert!(tabs.claim_agent(APP, &request).is_err());
    request["permit"] = tabs.prepare_agent(APP, &request).unwrap()["agentPermit"].clone();
    assert!(tabs.claim_agent(VIEWER, &request).is_err());
    tabs.claim_agent(APP, &request).unwrap();
    assert!(tabs.claim_agent(APP, &request).is_err());
}

/// The panel's `agentStart` names a chat, page and relay (`PreviewCommand` in src/shared/preview.ts).
#[test]
fn an_agent_is_let_in_with_what_the_panel_sends_and_keeps_the_pages_frame() {
    let (fake, mut tabs) = table();
    let layout = json!({"action":"layout","bounds":{"x":0,"y":0,"width":400,"height":300},"visible":true,"dpr":2});
    for owner in [APP, VIEWER] {
        command(&mut tabs, owner, layout.clone(), None).unwrap();
        command(
            &mut tabs,
            owner,
            json!({"action":"viewport","viewport":"phone"}),
            None,
        )
        .unwrap();
        let page = tabs.hosts[&owner].active.clone();
        let reconnect = json!({"tabId":"t1","pageId":page,"native":true,"reconnect":true});
        assert!(
            tabs.agent_begin(owner, &json!({"tabId":"t1","pageId":"stale","native":true}))
                .is_err()
        );
        let (_, start) = tabs
            .agent_begin(
                owner,
                &json!({"action":"agentStart","tabId":"t1","pageId":page,"url":"ws://127.0.0.1:9/extension","token":"k"}),
            )
            .unwrap();
        assert_eq!(start["tabId"], "t1");
        assert_eq!(start["wc"], shown_wc(&tabs, owner));
        tabs.publish(owner, &tabs.hosts[&owner].active.clone(), |_| {});
        let state = fake.last_push(owner);
        assert_eq!(
            state["agent"],
            json!({"tabId":"t1","attached":false,"lastAction":""})
        );
        assert_eq!(state["viewport"], "phone");
        tabs.stop_agent(owner);
        assert!(fake.last_push(owner)["agent"].is_null());
        assert!(tabs.agent_begin(owner, &reconnect).is_err());
        let (_, native) = tabs
            .agent_begin(owner, &json!({"tabId":"t1","pageId":page,"native":true}))
            .unwrap();
        assert!(
            serde_json::from_value::<super::agent::Start>(native)
                .unwrap()
                .native
        );
        tabs.stop_agent(owner);
    }
}

#[test]
fn new_tabs_stop_at_the_limit_and_closing_the_last_leaves_an_empty_one() {
    let (_fake, mut tabs) = table();
    for _ in 1..TAB_LIMIT {
        command(&mut tabs, APP, json!({"action":"newTab"}), None).unwrap();
    }
    assert_eq!(tabs.hosts[&APP].pages.len(), TAB_LIMIT);
    let error = command(&mut tabs, APP, json!({"action":"newTab"}), None).unwrap_err();
    assert_eq!(error.message, "Too many preview tabs");
    let ids: Vec<String> = tabs.hosts[&APP]
        .pages
        .iter()
        .map(|page| page.id.clone())
        .collect();
    for id in &ids {
        command(&mut tabs, APP, json!({"action":"closeTab","id":id}), None).unwrap();
    }
    let host = &tabs.hosts[&APP];
    assert_eq!(host.pages.len(), 1);
    assert!(!ids.contains(&host.active));
    let error = command(
        &mut tabs,
        APP,
        json!({"action":"selectTab","id":"gone"}),
        None,
    )
    .unwrap_err();
    assert_eq!(error.message, "Unknown preview tab");
}

#[test]
fn a_page_opens_at_most_four_tabs_in_two_seconds() {
    let (_fake, mut tabs) = table();
    command(&mut tabs, APP, json!({"action":"reload"}), None).unwrap();
    let wc = shown_wc(&tabs, APP);
    for _ in 0..6 {
        tabs.window_open(wc, Some("https://example.com/".into()));
    }
    assert_eq!(tabs.hosts[&APP].pages.len(), 5);
    // A refused address opens nothing.
    *_fake.now.lock().unwrap() += 2001.0;
    tabs.window_open(wc, None);
    assert_eq!(tabs.hosts[&APP].pages.len(), 5);
    tabs.window_open(wc, Some("https://example.com/".into()));
    assert_eq!(tabs.hosts[&APP].pages.len(), 6);
}

#[test]
fn a_viewers_pages_are_offscreen_windows_whose_stream_it_names() {
    let (fake, mut tabs) = table();
    assert_eq!(tabs.page_target(VIEWER, "stream").unwrap(), Value::Null);
    command(&mut tabs, VIEWER, json!({"action":"reload"}), None).unwrap();
    let window = &fake.calls("win.create")[0];
    assert_eq!(window["options"]["webPreferences"]["offscreen"], true);
    assert_eq!(
        window["options"]["webPreferences"]["session"],
        "preview-web-2"
    );
    let wc = shown_wc(&tabs, VIEWER);
    let opened = &fake.ops("streamOpen")[0];
    assert_eq!(opened["wcId"], wc);
    assert_eq!(opened["args"]["viewer"], VIEWER);
    assert_eq!(
        tabs.page_target(VIEWER, "stream").unwrap(),
        json!({"page":wc,"title":""})
    );
    // A viewer's panel at 3× streams a phone at 2×, its window sized for the host screen.
    fake.clear();
    let layout = json!({"action":"layout","bounds":{"x":0,"y":0,"width":390,"height":700},"visible":true,"dpr":3});
    command(&mut tabs, VIEWER, layout, None).unwrap();
    let configured = &fake.ops("streamConfigure")[0]["args"];
    // The stream takes a whole pixel width (`stream.rs` `Geometry::parse`), as JavaScript's `Math.round` gave.
    assert_eq!(configured["pixelWidth"].as_u64(), Some(780));
    assert_eq!(configured["maxFps"], 12);
    // Persistent profiles are this computer's own window's.
    let profile = json!({"action":"newTab","profile":{"id":"p1","name":"Work"}});
    assert!(command(&mut tabs, VIEWER, profile, None).is_err());
}

#[test]
fn a_deleted_profiles_tabs_close_wherever_they_are() {
    let (fake, mut tabs) = table();
    let profile = json!({"action":"newTab","profile":{"id":"p1","name":"Work"}});
    command(&mut tabs, APP, profile, None).unwrap();
    let host = &tabs.hosts[&APP];
    assert_eq!(host.pages.len(), 2);
    assert_eq!(host.active().partition, "preview-profile-p1");
    assert_eq!(tabs.window_state(APP)["tabs"][1]["profile"], "Work");
    assert!(
        fake.calls("session.create")
            .iter()
            .any(|p| p["partition"] == "preview-profile-p1")
    );
    tabs.close_profile_tabs("p1");
    let host = &tabs.hosts[&APP];
    assert_eq!(host.pages.len(), 1);
    assert!(host.active().profile.is_none());
}

#[test]
fn a_refused_dev_server_is_tried_again_while_shown() {
    let (fake, mut tabs) = table();
    let layout =
        json!({"action":"layout","bounds":{"x":0,"y":0,"width":400,"height":300},"visible":true});
    command(&mut tabs, APP, layout, None).unwrap();
    let wc = shown_wc(&tabs, APP);
    tabs.on_event(
        wc,
        "did-fail-load",
        &json!([
            -102,
            "ERR_CONNECTION_REFUSED",
            "http://localhost:3000/",
            true
        ]),
    );
    let page = tabs.hosts[&APP].active();
    assert!(page.state.retrying);
    assert_eq!(page.state.error.as_deref(), Some("ERR_CONNECTION_REFUSED"));
    fake.clear();
    fake.run_jobs(&mut tabs);
    assert_eq!(
        fake.ops("loadURL")[0]["args"]["url"],
        "http://localhost:3000/"
    );
    // A certificate error is no server coming up: no retry.
    tabs.on_event(
        wc,
        "did-fail-load",
        &json!([-202, "ERR_CERT", "https://example.com/", true]),
    );
    assert!(!tabs.hosts[&APP].active().state.retrying);
}

#[test]
fn the_owners_own_page_load_or_end_closes_its_preview() {
    let (fake, mut tabs) = table();
    command(&mut tabs, APP, json!({"action":"reload"}), None).unwrap();
    let wc = shown_wc(&tabs, APP);
    tabs.on_owner_event(
        APP as u64,
        "did-start-navigation",
        &json!([{"isMainFrame":true,"isSameDocument":true}]),
    );
    assert!(tabs.hosts.contains_key(&APP));
    tabs.on_owner_event(
        APP as u64,
        "did-start-navigation",
        &json!([{"isMainFrame":true,"isSameDocument":false}]),
    );
    assert!(!tabs.hosts.contains_key(&APP));
    assert!(fake.ops("close").iter().any(|p| p["wcId"] == wc));
    assert!(
        fake.ops("clearStorageData")
            .iter()
            .any(|p| p["partition"] == "preview-1")
    );
    assert!(tabs.saver.handles.is_empty());
}

#[test]
fn problems_keep_warnings_and_errors_and_reach_the_panel_once_debounced() {
    let (fake, mut tabs) = table();
    command(&mut tabs, APP, json!({"action":"reload"}), None).unwrap();
    let wc = shown_wc(&tabs, APP);
    let long = "é".repeat(2100);
    for level in ["info", "warning", "error"] {
        tabs.on_event(
            wc,
            "console-message",
            &json!([{"level":level,"message":long,"lineNumber":3,"sourceId":"a.js"}]),
        );
    }
    let problems = &tabs.hosts[&APP].active().state.problems;
    assert_eq!(problems.len(), 2);
    assert_eq!(
        problems[0]["message"].as_str().unwrap().chars().count(),
        2000
    );
    assert_eq!(fake.jobs.lock().unwrap().len(), 1);
    fake.run_jobs(&mut tabs);
    assert_eq!(fake.last_push(APP)["problems"].as_array().unwrap().len(), 2);
}

#[test]
fn addresses_follow_main_s_rules() {
    assert_eq!(
        preview_url("https://example.com"),
        Some("https://example.com/".into())
    );
    for refused in [
        "file:///etc",
        "https://user:pw@example.com/",
        "javascript:alert(1)",
        "omp-visual://v1-x/",
    ] {
        assert_eq!(preview_url(refused), None, "{refused}");
    }
    for loopback in [
        "http://localhost:3000/",
        "http://app.localhost/",
        "http://127.4.0.1/",
        "http://[::1]/",
        "http://0.0.0.0/",
    ] {
        assert!(loopback_url(loopback), "{loopback}");
    }
    assert!(!loopback_url("https://example.com/"));
    let id = "0123456789abcdef";
    assert_eq!(visual_destination(Some(id), "about:blank"), Some(None));
    assert_eq!(
        visual_destination(Some(id), &format!("omp-visual://v3-{id}/index.html")),
        Some(Some(3))
    );
    assert_eq!(
        visual_destination(Some("fedcba9876543210"), &format!("omp-visual://v3-{id}/")),
        None
    );
    assert_eq!(visual_destination(Some(id), "https://example.com/"), None);
}

#[test]
fn memory_saver_follows_the_stored_setting() {
    let policy = |values: Value| saver_policy(&values);
    let hour = 3_600_000;
    assert_eq!(policy(json!({})), (true, 4 * hour));
    assert_eq!(
        policy(json!({"previewMemorySaver":null,"previewMemorySaverHours":null})),
        (true, 4 * hour)
    );
    assert_eq!(
        policy(json!({"previewMemorySaver":false,"previewMemorySaverHours":12})),
        (false, 12 * hour)
    );
    for (stored, hours) in [(0.0, 1), (2.6, 3), (1000.0, 168)] {
        assert_eq!(
            policy(json!({"previewMemorySaverHours":stored})),
            (true, hours * hour)
        );
    }
    assert!(core_asks("previewTabs.memory"));
}
