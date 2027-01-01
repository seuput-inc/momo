//! The contracts `preview/agent-relay.test.ts` held: stock's wire protocol over one preview tab, the command
//! refusals, the child-session scope, detach, a paired host's loopback and a persistent profile's cookies.
use super::*;

const TAB: u64 = 7;
const USER_AGENT: &str = "Mozilla/5.0 Chrome/138.0.7204.0 Electron/36.9.5";

/// Main's side as `agent-relay.ts` drives it: the sessions checkpoint and what the debugger was sent.
#[derive(Default)]
struct Driver {
    sessions: Vec<String>,
    block_loopback: bool,
    persistent_profile: bool,
    disposed: bool,
    attached: bool,
    history: Value,
    sent: Vec<(String, Option<Value>, Option<String>)>,
    posted: Vec<Value>,
}

impl Driver {
    fn persistent() -> Driver {
        Driver {
            persistent_profile: true,
            ..Driver::default()
        }
    }

    /// One relay frame to its `rpcResult`, or None when it is no RPC.
    fn rpc(&mut self, frame: Value) -> Option<Value> {
        let reply = Rpc {
            binding: None,
            frame: frame.to_string(),
            tab: TAB,
            sessions: self.sessions.clone(),
            block_loopback: self.block_loopback,
            persistent_profile: self.persistent_profile,
            disposed: self.disposed,
        }
        .run();
        if reply.is_null() {
            return None;
        }
        if let Some(post) = reply.get("post") {
            return Some(post.clone());
        }
        let id = reply["id"].clone();
        let outcome = match reply["run"].as_str() {
            Some("attach") => {
                self.attached = true;
                Ok(Value::Null)
            }
            Some("detach") => {
                if self.attached {
                    self.attached = false;
                    self.detached("target closed", true);
                }
                Ok(Value::Null)
            }
            Some("send") => self.send(&reply),
            other => panic!("unexpected run {other:?}"),
        };
        let (result, error) = match outcome {
            Ok(result) => (result, None),
            Err(error) => (Value::Null, Some(error)),
        };
        Some(Answer { id, result, error }.frame())
    }

    fn send(&mut self, run: &Value) -> Result<Value, String> {
        let method = run["method"].as_str().unwrap().to_owned();
        let params = run.get("params").cloned();
        let session = run
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if run["history"] == true {
            self.sent
                .push(("Page.getNavigationHistory".into(), None, session.clone()));
            let history = History {
                history: json!({ "entries": self.history }),
                params: params.clone().unwrap_or(Value::Null),
                block_loopback: self.block_loopback,
            };
            if let Some(refused) = history.refusal() {
                return Err(refused.into());
            }
        }
        self.sent.push((method.clone(), params, session));
        Ok(if method == "Runtime.evaluate" {
            json!({ "result": { "type": "string", "value": "Example" } })
        } else {
            Value::Null
        })
    }

    fn send_rpc(&mut self, id: u32, method: &str, params: Value) -> Value {
        self.rpc(json!({ "t": "rpc", "id": id, "op": "send", "tabId": 7, "method": method, "params": params }))
            .unwrap()
    }

    fn session_rpc(&mut self, id: u32, session: &str, method: &str, params: Value) -> Value {
        self.rpc(json!({
            "t": "rpc", "id": id, "op": "send", "tabId": 7, "sessionId": session, "method": method, "params": params,
        }))
        .unwrap()
    }

    fn event(&mut self, method: &str, params: Value, session: Option<&str>) {
        let reply = Event {
            tab: json!(7),
            method: method.into(),
            params: Some(params),
            session_id: session.map(str::to_owned),
            sessions: self.sessions.clone(),
            persistent_profile: self.persistent_profile,
        }
        .run();
        self.sessions = serde_json::from_value(reply["sessions"].clone()).unwrap();
        if !reply["post"].is_null() {
            self.posted.push(reply["post"].clone());
        }
    }

    fn detached(&mut self, reason: &str, relay_initiated: bool) {
        let reply = Detached {
            tab: json!(7),
            reason: reason.into(),
            relay_initiated,
        }
        .run();
        self.sessions = serde_json::from_value(reply["sessions"].clone()).unwrap();
        self.posted.push(reply["post"].clone());
    }

    fn sent_methods(&self) -> Vec<&str> {
        self.sent
            .iter()
            .map(|(method, ..)| method.as_str())
            .collect()
    }
}

fn ok(answer: &Value) -> bool {
    answer["ok"] == true
}

fn refused(method: &str, params: Value) -> Option<String> {
    refused_command(method, &params, false, false)
}

#[test]
fn says_hello_with_the_one_preview_tab_in_stocks_discarded_tabs_protocol() {
    let page = || Page {
        id: json!(7),
        url: "https://example.com/".into(),
        title: "Example".into(),
        user_agent: USER_AGENT.into(),
    };
    let tab = json!({
        "tabId": 7, "url": "https://example.com/", "title": "Example", "active": true, "discarded": false,
        "windowId": 1, "pinned": false, "groupId": -1,
    });
    assert_eq!(
        Hello {
            instance_id: "momo-preview-x".into(),
            page: page(),
            attached: false,
        }
        .frame(),
        json!({
            "t": "hello",
            "instanceId": "momo-preview-x",
            "userAgent": USER_AGENT,
            "browserVersion": "Chrome/138.0.7204.0",
            "discardedTabsProtocol": 1,
            "tabs": [tab],
            "attachedTabIds": [],
        })
    );
    let attached = Hello {
        instance_id: "x".into(),
        page: page(),
        attached: true,
    }
    .frame();
    assert_eq!(attached["attachedTabIds"], json!([7]));
    assert_eq!(
        json!({ "t": "tabUpdated", "tab": page().snapshot() }),
        json!({ "t": "tabUpdated", "tab": tab })
    );
    assert_eq!(
        browser_version("Mozilla/5.0 Chrome/ Chrome/1.2"),
        "Chrome/1.2"
    );
    assert_eq!(browser_version("Mozilla/5.0"), "Chrome/unknown");
}

#[test]
fn attaches_forwards_commands_and_events_with_session_ids() {
    let mut driver = Driver::default();
    assert_eq!(
        driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 })),
        Some(json!({ "t": "rpcResult", "id": 1, "ok": true, "result": {} }))
    );
    assert!(driver.attached);
    assert_eq!(
        driver.send_rpc(
            2,
            "Runtime.evaluate",
            json!({ "expression": "document.title" })
        ),
        json!({ "t": "rpcResult", "id": 2, "ok": true, "result": { "result": { "type": "string", "value": "Example" } } })
    );
    driver.event(
        "Target.attachedToTarget",
        json!({ "sessionId": "child-1", "targetInfo": { "type": "iframe", "targetId": "frame-1" }, "waitingForDebugger": false }),
        None,
    );
    assert!(ok(&driver.session_rpc(
        3,
        "child-1",
        "Runtime.enable",
        json!({})
    )));
    assert_eq!(
        driver
            .sent
            .iter()
            .map(|(method, _, session)| (method.as_str(), session.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("Runtime.evaluate", None),
            ("Runtime.enable", Some("child-1"))
        ]
    );
    driver.event(
        "Page.loadEventFired",
        json!({ "timestamp": 1 }),
        Some("child-1"),
    );
    assert_eq!(
        driver.posted.last(),
        Some(&json!({
            "t": "cdpEvent", "tabId": 7, "sessionId": "child-1", "method": "Page.loadEventFired",
            "params": { "timestamp": 1 },
        }))
    );
    // An event of the page's own session carries no session id.
    driver.event("Page.loadEventFired", json!({}), Some(""));
    assert_eq!(driver.posted.last().unwrap().get("sessionId"), None);
}

#[test]
fn ignores_frames_that_are_no_rpc() {
    let mut driver = Driver::default();
    for frame in [
        json!({ "t": "pong" }),
        json!({ "t": "rpc", "op": "attach" }),
        json!({ "t": "rpc", "id": "1", "op": "attach" }),
        json!({ "t": "rpc", "id": 1 }),
        json!({ "t": "rpc", "id": 1, "op": "send", "params": [1] }),
        json!({ "t": "rpc", "id": 1, "op": "send", "tabId": "7" }),
        json!({ "t": "rpc", "id": 1, "op": "send", "sessionId": 3 }),
        json!({ "t": "rpc", "id": 1, "op": "send", "method": null }),
        json!([1]),
    ] {
        assert_eq!(driver.rpc(frame.clone()), None, "{frame}");
    }
    assert_eq!(
        Rpc {
            binding: None,
            frame: "{not json".into(),
            tab: TAB,
            sessions: Vec::new(),
            block_loopback: false,
            persistent_profile: false,
            disposed: false,
        }
        .run(),
        Value::Null
    );
}

#[test]
fn refuses_navigation_off_http_browser_wide_commands_and_new_or_closed_tabs() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    for frame in [
        json!({ "t": "rpc", "id": 2, "op": "send", "tabId": 7, "method": "Page.navigate", "params": { "url": "file:///etc/passwd" } }),
        json!({ "t": "rpc", "id": 3, "op": "send", "tabId": 7, "method": "Page.setDownloadBehavior", "params": { "behavior": "allow" } }),
        json!({ "t": "rpc", "id": 4, "op": "send", "tabId": 7, "method": "Browser.setDownloadBehavior", "params": {} }),
        json!({ "t": "rpc", "id": 5, "op": "createTab", "url": "https://example.org/" }),
        json!({ "t": "rpc", "id": 6, "op": "removeTab", "tabId": 7 }),
        json!({ "t": "rpc", "id": 7, "op": "send", "tabId": 99, "method": "Runtime.enable" }),
        json!({ "t": "rpc", "id": 8, "op": "nonsense" }),
    ] {
        assert!(!ok(&driver.rpc(frame.clone()).unwrap()), "{frame}");
    }
    assert_eq!(
        driver.rpc(json!({ "t": "rpc", "id": 7, "op": "send", "tabId": 99, "method": "Runtime.enable" }))
            .unwrap()["error"],
        "No preview tab 99"
    );
    assert!(driver.sent.is_empty());
    assert!(ok(&driver.send_rpc(
        8,
        "Page.navigate",
        json!({ "url": "https://a.test/" })
    )));
    assert_eq!(
        driver
            .rpc(json!({ "t": "rpc", "id": 9, "op": "group", "tabIds": [7], "title": "omp", "color": "cyan" }))
            .unwrap()["result"],
        json!({ "grouped": {} })
    );
    // Groups name other tab ids without being refused; activating our tab answers nothing.
    assert!(ok(&driver
        .rpc(json!({ "t": "rpc", "id": 10, "op": "ungroup", "tabId": 3 }))
        .unwrap()));
    assert_eq!(
        driver.rpc(json!({ "t": "rpc", "id": 11, "op": "activateTab", "tabId": 7 })),
        Some(json!({ "t": "rpcResult", "id": 11, "ok": true, "result": {} }))
    );
}

#[test]
fn refuses_every_method_outside_the_pages_own_domains_and_the_dangerous_ones_inside_them() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let methods = [
        "Target.getTargets",
        "Target.setDiscoverTargets",
        "Target.attachToTarget",
        "Target.attachToBrowserTarget",
        "Target.sendMessageToTarget",
        "Target.activateTarget",
        "Target.getTargetInfo",
        "Target.createTarget",
        "Target.closeTarget",
        "Target.createBrowserContext",
        "Target.disposeBrowserContext",
        "Target.exposeDevToolsProtocol",
        "DOM.setFileInputFiles",
        "Page.setInterceptFileChooserDialog",
        "Input.setInterceptDrags",
        "Page.close",
        "Page.crash",
        "Page.navigateToHistoryEntry",
        "Page.setDownloadBehavior",
        "Security.setIgnoreCertificateErrors",
        "Security.setOverrideCertificateErrors",
        "Security.handleCertificateError",
        "Browser.close",
        "Browser.getVersion",
        "SystemInfo.getInfo",
        "Tethering.bind",
        "Tracing.start",
        "Memory.getDOMCounters",
        "constructor",
        "toString",
        "__proto__.x",
        "",
    ];
    for (index, method) in methods.into_iter().enumerate() {
        let id = 10 + u32::try_from(index).unwrap();
        assert!(!ok(&driver.send_rpc(id, method, json!({}))), "{method}");
        assert!(refused(method, json!({})).is_some(), "{method}");
    }
    assert!(driver.sent.is_empty());
}

#[test]
fn forwards_the_commands_stocks_browser_tool_needs() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let methods = [
        "Runtime.enable",
        "Runtime.callFunctionOn",
        "Page.enable",
        "Page.captureScreenshot",
        "Page.stopLoading",
        "Page.setWebLifecycleState",
        "Page.handleJavaScriptDialog",
        "DOM.getDocument",
        "Input.dispatchMouseEvent",
        "Network.enable",
        "Fetch.disable",
        "Emulation.setUserAgentOverride",
        "Inspector.enable",
        "Profiler.start",
        "Target.setAutoAttach",
    ];
    for (index, method) in methods.into_iter().enumerate() {
        let id = 100 + u32::try_from(index).unwrap();
        assert!(ok(&driver.send_rpc(id, method, json!({}))), "{method}");
    }
    assert_eq!(driver.sent_methods(), methods);
    // A command without params goes out without them.
    driver.rpc(json!({ "t": "rpc", "id": 200, "op": "send", "tabId": 7, "method": "Page.enable" }));
    assert_eq!(driver.sent.last().unwrap().1, None);
}

#[test]
fn lets_back_and_forward_through_once_the_entrys_url_is_http_or_about_blank() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    driver.history = json!([
        { "id": 1, "url": "about:blank" },
        { "id": 2, "url": "https://a.test/" },
        { "id": 3, "url": "file:///etc/passwd" },
        { "id": 4, "url": "chrome://gpu" },
    ]);
    let mut go = |id: u32, entry: Value| {
        let params = if entry.is_null() {
            json!({})
        } else {
            json!({ "entryId": entry })
        };
        driver.send_rpc(id, "Page.navigateToHistoryEntry", params)
    };
    assert!(ok(&go(2, json!(1))));
    assert!(ok(&go(3, json!(2))));
    for (id, entry) in [
        (4, json!(3)),
        (5, json!(4)),
        (6, json!(99)),
        (7, json!("2")),
        (8, Value::Null),
    ] {
        assert!(!ok(&go(id, entry.clone())), "{entry}");
    }
    assert_eq!(
        driver.sent_methods(),
        [
            "Page.getNavigationHistory",
            "Page.navigateToHistoryEntry",
            "Page.getNavigationHistory",
            "Page.navigateToHistoryEntry",
            "Page.getNavigationHistory",
            "Page.getNavigationHistory",
            "Page.getNavigationHistory",
        ]
    );
    assert_eq!(
        driver
            .sent
            .iter()
            .filter(|(method, ..)| method == "Page.navigateToHistoryEntry")
            .map(|(_, params, _)| params.clone().unwrap())
            .collect::<Vec<_>>(),
        [json!({ "entryId": 1 }), json!({ "entryId": 2 })]
    );
    // A paired host's agent goes back to this computer's own addresses no more than forward to them.
    let local = History {
        history: json!({ "entries": [{ "id": 1, "url": "http://localhost:3000/" }] }),
        params: json!({ "entryId": 1 }),
        block_loopback: true,
    };
    assert!(local.refusal().unwrap().contains("own addresses"));
}

#[test]
fn answers_tracing_with_a_reason_the_agents_tool_error_can_show() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let answer = driver.send_rpc(2, "Tracing.start", json!({}));
    assert!(!ok(&answer));
    let error = answer["error"].as_str().unwrap();
    assert!(
        error.contains("Tracing") && error.contains("traceStart") && error.contains("browser-wide")
    );
    assert!(driver.sent.is_empty());
}

#[test]
fn refuses_a_drag_that_carries_files_and_forwards_one_that_carries_text() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let mut drag = |id: u32, data: Value| {
        driver.send_rpc(
            id,
            "Input.dispatchDragEvent",
            json!({ "type": "drop", "x": 1, "y": 1, "data": data }),
        )
    };
    for (id, data) in [
        (2, json!({ "items": [], "files": ["/etc/hosts"] })),
        (3, json!({ "items": [], "files": "/etc/hosts" })),
        (
            4,
            json!({ "items": [{ "mimeType": "text/uri-list", "data": "file:///etc/hosts" }] }),
        ),
        (
            5,
            json!({ "items": [{ "mimeType": "text/uri-list", "data": "https://a.test/\n  FILE:///etc/hosts" }] }),
        ),
    ] {
        let answer = drag(id, data.clone());
        assert!(!ok(&answer), "{data}");
        assert!(answer["error"].as_str().unwrap().contains("files"));
    }
    assert!(driver.sent.is_empty());
    let mut drag = |id: u32, data: Value| {
        driver.send_rpc(
            id,
            "Input.dispatchDragEvent",
            json!({ "type": "drop", "x": 1, "y": 1, "data": data }),
        )
    };
    assert!(ok(&drag(
        6,
        json!({ "items": [{ "mimeType": "text/plain", "data": "hello" }], "files": [] })
    )));
    assert!(ok(&drag(
        7,
        json!({ "items": [{ "mimeType": "text/plain", "data": "hello" }] })
    )));
    assert_eq!(
        driver.sent_methods(),
        ["Input.dispatchDragEvent", "Input.dispatchDragEvent"]
    );
}

#[test]
fn loads_a_network_resource_for_the_page_only_from_an_http_url() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let mut load = |id: u32, url: Value| {
        driver.send_rpc(
            id,
            "Network.loadNetworkResource",
            json!({ "frameId": "f", "url": url, "options": { "disableCache": true, "includeCredentials": false } }),
        )
    };
    for (id, url) in [
        (2, json!("file:///etc/hosts")),
        (3, json!("FILE:///etc/hosts")),
        (4, json!("chrome://version")),
        (5, json!("data:text/plain,x")),
        (6, Value::Null),
    ] {
        let answer = load(id, url.clone());
        assert!(!ok(&answer), "{url}");
        assert!(answer["error"].as_str().unwrap().contains("http(s)"));
    }
    assert!(ok(&load(7, json!("https://example.com/app.js.map"))));
    assert_eq!(driver.sent_methods(), ["Network.loadNetworkResource"]);
}

#[test]
fn only_reaches_sessions_this_pages_own_debugger_announced() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    // Never announced: for example a session the agent opened onto the app window.
    assert!(!ok(&driver.session_rpc(
        2,
        "app-window",
        "Runtime.evaluate",
        json!({})
    )));
    assert!(!ok(&driver.session_rpc(
        3,
        "",
        "Runtime.evaluate",
        json!({})
    )));
    assert!(driver.sent.is_empty());
    // A child of this page (an out-of-process frame) is announced and reachable until it detaches.
    driver.event(
        "Target.attachedToTarget",
        json!({ "sessionId": "frame-session", "targetInfo": { "type": "iframe", "targetId": "frame-1" }, "waitingForDebugger": false }),
        None,
    );
    assert!(ok(&driver.session_rpc(
        4,
        "frame-session",
        "Runtime.enable",
        json!({})
    )));
    assert!(ok(&driver.session_rpc(
        5,
        "frame-session",
        "Target.setAutoAttach",
        json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }),
    )));
    // A session announced for another page-like target is not this page's child.
    for (session, kind) in [
        ("other-page", "page"),
        ("other-tab", "tab"),
        ("browser", "browser"),
    ] {
        driver.event(
            "Target.attachedToTarget",
            json!({ "sessionId": session, "targetInfo": { "type": kind, "targetId": session } }),
            None,
        );
        assert!(
            !ok(&driver.session_rpc(6, session, "Runtime.evaluate", json!({}))),
            "{kind}"
        );
    }
    // Detaching a session needs a session that was announced.
    assert!(!ok(&driver.send_rpc(
        7,
        "Target.detachFromTarget",
        json!({ "sessionId": "app-window" })
    )));
    assert!(!ok(&driver.send_rpc(
        7,
        "Target.detachFromTarget",
        json!({})
    )));
    assert!(ok(&driver.send_rpc(
        8,
        "Target.detachFromTarget",
        json!({ "sessionId": "frame-session" })
    )));
    driver.event(
        "Target.detachedFromTarget",
        json!({ "sessionId": "frame-session" }),
        None,
    );
    assert!(!ok(&driver.session_rpc(
        9,
        "frame-session",
        "Runtime.enable",
        json!({})
    )));
    // Announced sessions end with the debugger attachment.
    driver.event(
        "Target.attachedToTarget",
        json!({ "sessionId": "worker-session", "targetInfo": { "type": "worker", "targetId": "worker-1" } }),
        None,
    );
    assert_eq!(driver.sessions, ["worker-session"]);
    driver.rpc(json!({ "t": "rpc", "id": 10, "op": "detach", "tabId": 7 }));
    driver.rpc(json!({ "t": "rpc", "id": 11, "op": "attach", "tabId": 7 }));
    assert!(!ok(&driver.session_rpc(
        12,
        "worker-session",
        "Runtime.enable",
        json!({})
    )));
}

#[test]
fn marks_a_relay_requested_detach_and_refuses_after_dispose() {
    let mut driver = Driver::default();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    driver.rpc(json!({ "t": "rpc", "id": 2, "op": "detach", "tabId": 7 }));
    assert_eq!(
        driver
            .posted
            .iter()
            .find(|message| message["t"] == "detached"),
        Some(
            &json!({ "t": "detached", "tabId": 7, "reason": "target closed", "relayInitiated": true })
        )
    );
    driver.disposed = true;
    let answer = driver
        .rpc(json!({ "t": "rpc", "id": 4, "op": "attach", "tabId": 7 }))
        .unwrap();
    assert!(!ok(&answer));
    assert_eq!(answer["error"], "The preview stopped sharing this page");
}

#[test]
fn answers_the_debuggers_result_or_error() {
    assert_eq!(
        Answer {
            id: json!(3),
            result: json!("text"),
            error: None,
        }
        .frame(),
        json!({ "t": "rpcResult", "id": 3, "ok": true, "result": {} })
    );
    assert_eq!(
        Answer {
            id: json!(3),
            result: Value::Null,
            error: Some("No node".into()),
        }
        .frame(),
        json!({ "t": "rpcResult", "id": 3, "ok": false, "error": "No node" })
    );
}

#[test]
fn checks_commands_and_the_relay_endpoint() {
    assert_eq!(
        refused("Page.navigate", json!({ "url": "about:blank" })),
        None
    );
    assert!(refused("Page.navigate", json!({ "url": "javascript:alert(1)" })).is_some());
    assert!(refused("Page.navigate", json!({ "url": "https://user:pw@a.test/" })).is_some());
    assert_eq!(refused("Input.dispatchMouseEvent", json!({})), None);
    assert!(refused("SystemInfo.getInfo", json!({})).is_some());
    let token = "abcdefghijklmnopqrstuvwxyz012345";
    assert_eq!(
        extension_url("http://127.0.0.1:9333", token),
        Some(format!("ws://127.0.0.1:9333/ext?token={token}"))
    );
    assert_eq!(
        extension_url("http://127.0.0.1:9333/", token),
        Some(format!("ws://127.0.0.1:9333/ext?token={token}"))
    );
    for url in [
        "http://localhost:9333",
        "http://127.0.0.1:9333/x",
        "https://127.0.0.1:9333",
        "http://127.0.0.1",
        "http://127.0.0.1:9333?x=1",
        "http://u:p@127.0.0.1:9333",
        "not a url",
    ] {
        assert_eq!(extension_url(url, token), None, "{url}");
    }
    assert_eq!(extension_url("http://127.0.0.1:9333", "short"), None);
    assert_eq!(
        extension_url("http://127.0.0.1:9333", "abcdefghijklmnop/q"),
        None
    );
}

#[test]
fn keeps_a_paired_hosts_agent_off_this_computers_own_addresses() {
    for url in [
        "http://localhost:3000/",
        "http://127.0.0.1:47831/",
        "http://[::1]:8080/",
        "http://app.localhost/",
        "http://0.0.0.0:80/",
        "http://[::]/",
    ] {
        let params = json!({ "url": url });
        assert_eq!(
            refused_command("Page.navigate", &params, false, false),
            None,
            "{url}"
        );
        assert!(
            refused_command("Page.navigate", &params, true, false)
                .unwrap()
                .contains("own addresses"),
            "{url}"
        );
    }
    let navigate =
        |url: &str| refused_command("Page.navigate", &json!({ "url": url }), true, false);
    assert_eq!(navigate("https://example.com/"), None);
    assert_eq!(navigate("about:blank"), None);
    assert!(navigate("file:///etc/passwd").unwrap().contains("http(s)"));
}

#[test]
fn never_hands_a_persistent_profiles_cookies_to_the_agent() {
    for method in [
        "Network.getAllCookies",
        "Network.getCookies",
        "Network.setCookie",
        "Network.deleteCookies",
        "Storage.getCookies",
        "Storage.setCookies",
        "Storage.clearDataForOrigin",
    ] {
        assert!(
            refused_command(method, &json!({}), false, true)
                .unwrap()
                .contains("sign-ins"),
            "{method}"
        );
        assert_eq!(refused(method, json!({})), None, "{method}");
    }
    // The page itself stays the agent's to drive.
    assert_eq!(
        refused_command("Network.enable", &json!({}), false, true),
        None
    );
    assert_eq!(
        refused_command("Runtime.evaluate", &json!({}), false, true),
        None
    );
}

#[test]
fn refuses_cookie_methods_on_a_persistent_profiles_page_through_the_protocol() {
    let mut driver = Driver::persistent();
    driver.rpc(json!({ "t": "rpc", "id": 1, "op": "attach", "tabId": 7 }));
    let answer = driver.send_rpc(2, "Network.getAllCookies", json!({}));
    assert!(!ok(&answer));
    assert!(answer["error"].as_str().unwrap().contains("sign-ins"));
    assert!(driver.sent.is_empty());
}

#[test]
fn refuses_interception_and_header_injection_on_a_persistent_profiles_page() {
    let params = json!({ "url": "https://example.com/" });
    for method in [
        "Fetch.enable",
        "Fetch.fulfillRequest",
        "Fetch.continueResponse",
        "Fetch.continueRequest",
        "Fetch.continueWithAuth",
        "Network.setExtraHTTPHeaders",
        "Network.setRequestInterception",
        "Network.continueInterceptedRequest",
        "Network.loadNetworkResource",
        "Storage.runBounceTrackingMitigations",
    ] {
        assert!(
            refused_command(method, &params, false, true)
                .unwrap()
                .contains("sign-ins"),
            "{method}"
        );
        assert_eq!(refused(method, params.clone()), None, "{method}");
    }
}

#[test]
fn never_forwards_a_persistent_profiles_cookies_in_network_events() {
    let events = [
        (
            "Network.requestWillBeSentExtraInfo",
            json!({ "requestId": "1", "associatedCookies": [{ "cookie": { "value": "s" } }] }),
        ),
        (
            "Network.responseReceivedExtraInfo",
            json!({ "requestId": "1", "headers": { "set-cookie": "sid=s" }, "headersText": "x" }),
        ),
        (
            "Network.requestWillBeSent",
            json!({ "requestId": "1", "request": { "url": "https://example.com/", "headers": { "Cookie": "sid=s", "Accept": "*/*" } } }),
        ),
        (
            "Network.responseReceived",
            json!({
                "requestId": "1",
                "response": {
                    "status": 200,
                    "headers": { "Set-Cookie": "sid=s", "content-type": "text/html" },
                    "requestHeaders": { "COOKIE": "sid=s" },
                    "headersText": "Set-Cookie: sid=s",
                    "requestHeadersText": "Cookie: sid=s",
                },
            }),
        ),
        (
            "Network.webSocketWillSendHandshakeRequest",
            json!({ "requestId": "2", "request": { "headers": { "cookie": "sid=s", "Origin": "https://example.com" } } }),
        ),
        (
            "Network.webSocketHandshakeResponseReceived",
            json!({ "requestId": "2", "response": { "status": 101, "headers": { "set-cookie": "sid=s" }, "requestHeadersText": "x" } }),
        ),
        (
            "Audits.issueAdded",
            json!({ "issue": { "details": { "cookieIssueDetails": { "rawCookieLine": "sid=s" } } } }),
        ),
        (
            "Network.requestWillBeSent",
            json!({ "headers": [{ "name": "Cookie", "value": "sid=s" }, { "name": "Accept", "value": "*/*" }] }),
        ),
    ];
    let mut persistent = Driver::persistent();
    let mut ephemeral = Driver::default();
    for (method, params) in &events {
        persistent.event(method, params.clone(), None);
        ephemeral.event(method, params.clone(), None);
    }
    assert_eq!(
        persistent
            .posted
            .iter()
            .map(|message| message["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.webSocketWillSendHandshakeRequest",
            "Network.webSocketHandshakeResponseReceived",
            "Audits.issueAdded",
            "Network.requestWillBeSent",
        ]
    );
    let text = serde_json::to_string(&persistent.posted)
        .unwrap()
        .to_lowercase();
    assert!(
        !text.contains("sid=s") && !text.contains("\"cookie\"") && !text.contains("\"set-cookie\"")
    );
    assert_eq!(
        persistent.posted[0]["params"],
        json!({ "requestId": "1", "request": { "url": "https://example.com/", "headers": { "Accept": "*/*" } } })
    );
    assert_eq!(
        persistent.posted[1]["params"],
        json!({ "requestId": "1", "response": { "status": 200, "headers": { "content-type": "text/html" }, "requestHeaders": {} } })
    );
    assert_eq!(
        persistent.posted[2]["params"],
        json!({ "requestId": "2", "request": { "headers": { "Origin": "https://example.com" } } })
    );
    assert_eq!(
        persistent.posted[5]["params"],
        json!({ "headers": [{ "name": "Accept", "value": "*/*" }] })
    );
    assert_eq!(
        ephemeral
            .posted
            .iter()
            .map(|message| message["params"].clone())
            .collect::<Vec<_>>(),
        events
            .iter()
            .map(|(_, params)| params.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_hub_kind_answers_each_method() {
    let call = |method: &str, params: Value| {
        let raw = serde_json::value::to_raw_value(&params).unwrap();
        match (KIND.call)(1, method, &raw) {
            Outcome::Now(result) => result.map_err(|fault| fault.code),
            Outcome::Later(_) => panic!("{method} answers later"),
        }
    };
    assert_eq!(
        call(
            "endpoint",
            json!({ "url": "http://127.0.0.1:9", "token": "abcdefghijklmnopq" })
        ),
        Ok(json!("ws://127.0.0.1:9/ext?token=abcdefghijklmnopq"))
    );
    assert_eq!(
        call(
            "rpc",
            json!({ "frame": "{\"t\":\"rpc\",\"id\":1,\"op\":\"send\",\"tabId\":7,\"method\":\"Page.navigateToHistoryEntry\",\"params\":{\"entryId\":2}}", "tab": 7 })
        ),
        Ok(
            json!({ "run": "send", "method": "Page.navigateToHistoryEntry", "params": { "entryId": 2 }, "history": true, "id": 1 })
        )
    );
    assert_eq!(
        call(
            "history",
            json!({ "history": { "entries": [{ "id": 2, "url": "https://a.test/" }] }, "params": { "entryId": 2 } })
        ),
        Ok(Value::Null)
    );
    assert_eq!(
        call(
            "tabUpdated",
            json!({ "id": 7, "url": "about:blank", "title": "" })
        )
        .unwrap()["tab"]["url"],
        "about:blank"
    );
    assert_eq!(
        call(
            "detached",
            json!({ "tab": 7, "reason": "target closed", "relayInitiated": false })
        )
        .unwrap()["sessions"],
        json!([])
    );
    assert!(call("nope", json!({})).is_err());
}

#[test]
fn web_destinations_share_the_relay_url_parser_but_defer_loopback_to_the_live_viewer() {
    for url in ["https://example.com/", "HTTP://EXAMPLE.COM/a"] {
        assert_eq!(web_destination(url), "web");
    }
    for url in [
        "http://127.1",
        "http://[::1]/",
        "http://dev.localhost.:3000",
        "https://0.0.0.0",
    ] {
        assert_eq!(web_destination(url), "loopback");
    }
    for url in [
        "about:blank",
        "not a url",
        "file:///index.html",
        "https://user:pass@example.com/",
    ] {
        assert_eq!(web_destination(url), "refused");
    }
}

#[test]
fn vault_revoked_binding_cannot_run_even_root_commands() {
    for method in [
        "DOM.getDocument",
        "Network.getRequestPostData",
        "Runtime.evaluate",
        "Page.captureScreenshot",
        "Momo.listCredentials",
        "Momo.fillCredential",
    ] {
        let step = Rpc {
            binding: Some("expired".into()),
            frame: json!({"t":"rpc","op":"send","id":1,"tabId":TAB,"method":method}).to_string(),
            tab: TAB,
            sessions: vec![],
            block_loopback: false,
            persistent_profile: false,
            disposed: false,
        }
        .run();
        assert_eq!(step["post"]["ok"], false, "{method}");
    }
}

#[test]
fn vault_calls_are_host_steps_only_for_the_bound_local_tab() {
    let tab = 83881;
    let binding = "vault-fixture";
    let id = "1234567890abcdef1234567890abcdef";
    let rpc = |method: &str, params: Value, remote: bool, child: bool| {
        let mut frame =
            json!({"t":"rpc","op":"send","id":1,"tabId":tab,"method":method,"params":params});
        if child {
            frame["sessionId"] = json!("child");
        }
        Rpc {
            binding: Some(binding.into()),
            frame: frame.to_string(),
            tab,
            sessions: vec![],
            block_loopback: remote,
            persistent_profile: false,
            disposed: false,
        }
        .run()
    };
    LOCAL_RELAYS.relock().insert(
        tab,
        LocalRelay {
            tab,
            socket: 1,
            binding: binding.into(),
            persistent_profile: false,
            sessions: vec!["child".into()],
        },
    );
    let fill = "Momo.fillCredential";
    assert_eq!(
        rpc("Momo.listCredentials", json!({}), false, false)["run"],
        "vaultList"
    );
    assert_eq!(
        rpc(fill, json!({"id":id}), false, false),
        json!({"id":1,"run":"vaultFill","reference":id})
    );
    for refused in [
        rpc(fill, json!({"id":id}), true, false),
        rpc(fill, json!({"id":id}), false, true),
        rpc(
            fill,
            json!({"id":id,"selector":"synthetic-extra"}),
            false,
            false,
        ),
        rpc(fill, json!({"id":"synthetic-extra"}), false, false),
        rpc(
            "Momo.listCredentials",
            json!({"url":"synthetic-extra"}),
            false,
            false,
        ),
    ] {
        assert_eq!(refused["post"]["ok"], false);
        assert!(!refused.to_string().contains("synthetic-extra"));
    }
    LOCAL_RELAYS.relock().remove(&tab);
    assert_eq!(
        rpc(fill, json!({"id":id}), false, false)["post"]["ok"],
        false
    );
}

#[test]
fn preview_control_is_bounded_and_uses_the_same_navigation_policy() {
    let mut driver = Driver::default();
    for frame in [
        json!({"t":"rpc","op":"preview","id":-1,"params":{"action":"inspect"}}),
        json!({"t":"rpc","op":"preview","id":1,"method":"grant","params":{"action":"inspect"}}),
        json!({"t":"rpc","op":"preview","id":-1,"method":"grant","tabId":TAB,"params":{"action":"inspect"}}),
    ] {
        assert!(!ok(&driver.rpc(frame).unwrap()));
    }
    let step = |args: Value, remote| {
        Rpc {
            frame: json!({"t":"rpc","op":"preview","id":-1,"method":"grant","params":args})
                .to_string(),
            binding: None,
            sessions: vec![],
            tab: TAB,
            disposed: false,
            persistent_profile: true,
            block_loopback: remote,
        }
        .run()
    };
    for args in [
        json!({"action":"annotate","selector":"#save","text":"Save here"}),
        json!({"action":"inspect"}),
        json!({"action":"clear"}),
        json!({"action":"click","selector":"#go"}),
        json!({"action":"navigate","url":"https://example.org"}),
    ] {
        let run = step(args.clone(), true);
        assert_eq!(run["run"], "preview", "{run}");
        assert_eq!(run["params"], args);
        assert_eq!(run["grant"], "grant");
    }
    for args in [
        json!({"action":"inspect","tabId":"elsewhere"}),
        json!({"action":"annotate","selector":"a","text":"  "}),
        json!({"action":"annotate","selector":"a","text":"가".repeat(501)}),
        json!({"action":"click","selector":""}),
        json!({"action":"click","selector":"a".repeat(1025)}),
        json!({"action":"navigate","url":"file:///secret"}),
        json!({"action":"navigate","url":"about:blank"}),
        json!({"action":"navigate","url":"http://127.0.0.1"}),
        json!({"action":"send","method":"Runtime.evaluate"}),
    ] {
        assert_eq!(step(args.clone(), true)["post"]["ok"], false, "{args}");
    }
    assert_eq!(
        step(json!({"action":"navigate","url":"http://localhost"}), false)["run"],
        "preview"
    );
}
