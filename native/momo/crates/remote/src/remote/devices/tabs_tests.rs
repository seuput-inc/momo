//! What the core's remote tabs hand the pool and main: the pool's reading of an ask, a status's failure, each event's
//! feeds (as main's pool listener fed a `RemoteSidecar`), and which `tab.event` frames reach a tab.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::*;
use crate::remote::devices::tab::{Out, Turn};

fn feeds(out: Out) -> (Vec<(&'static str, Value, bool)>, &'static str, Value) {
    let forward = HashMap::from([("bridge".to_string(), "TAB_BRIDGE".to_string())]);
    let (feeds, name, arg, _) = feeds_of(out, &forward);
    (feeds, name, arg)
}

fn event(name: &str, arg: Value) -> Out {
    Out::Event {
        name: name.into(),
        arg,
    }
}

fn approval(options: &[&str]) -> Value {
    json!({"method": "select", "title": "Allow tool: bash\nls", "options": options})
}

#[test]
fn reads_a_stock_tool_approval_in_each_of_its_shapes() {
    assert!(is_approval_select(&approval(&["Approve", "Deny"])));
    assert!(is_approval_select(&approval(&[
        "Approve",
        "Approve bash for this session",
        "Deny"
    ])));
    assert!(is_approval_select(&approval(&[
        "Approve Directory: /a",
        "Approve File",
        "Always Approve Directory: /a",
        "Always Approve File",
        "Approve Once",
        "Approve bash for this session",
        "Deny",
    ])));
    // Not stock's: grants without their "Always" twins, the wrong once label, Deny not last, another title.
    assert!(!is_approval_select(&approval(&[
        "Approve File",
        "Approve Once",
        "Deny"
    ])));
    assert!(!is_approval_select(&approval(&[
        "Approve File",
        "Always Approve File",
        "Approve",
        "Deny"
    ])));
    assert!(!is_approval_select(&approval(&["Deny", "Approve"])));
    assert!(!is_approval_select(&approval(&[
        "Approve Directory: ",
        "Always Approve Directory: ",
        "Approve Once",
        "Deny"
    ])));
    assert!(!is_approval_select(
        &json!({"method": "select", "title": "Pick one", "options": ["Approve", "Deny"]})
    ));
    assert!(!is_approval_select(
        &json!({"method": "confirm", "title": "Allow tool: bash", "options": ["Approve", "Deny"]})
    ));
    assert!(!is_approval_select(
        &json!({"method": "select", "title": "Allow tool: bash", "options": []})
    ));
}

#[test]
fn reads_an_asks_kinds_and_headline_as_the_pool_does() {
    assert_eq!(
        kinds_of(&json!({"method": "input", "title": "  Name?\nmore"})),
        json!({"blocking": true, "signIn": true, "approval": false, "label": "Name?"})
    );
    assert_eq!(
        kinds_of(&json!({"method": "notify", "message": "Open the link"})),
        json!({"blocking": false, "signIn": true, "approval": false, "label": ""})
    );
    assert_eq!(
        kinds_of(&json!({"method": "notify", "notifyType": "error"}))["signIn"],
        false
    );
    assert_eq!(
        kinds_of(&json!({"method": "ask", "questions": [{"question": "", "header": "Which?"}]}))["label"],
        "Which?"
    );
    assert_eq!(
        kinds_of(
            &json!({"method": "ask", "questions": [{"question": "Why?", "header": "Which?"}]})
        )["label"],
        "Why?"
    );
    let approval = kinds_of(&approval(&["Approve", "Deny"]));
    assert_eq!(
        (approval["approval"].clone(), approval["blocking"].clone()),
        (json!(true), json!(true))
    );
    // 240 UTF-16 units, a surrogate pair counted as two.
    let long = format!("{}{}", "가".repeat(239), "😀");
    let label = headline(&json!({"method": "confirm", "title": long}));
    assert_eq!(label.encode_utf16().count(), 239 + 1);
}

#[test]
fn hands_the_pool_a_status_with_its_turn_and_failure_then_the_page_its_payload() {
    let payload =
        json!({"status": "error", "message": "boom", "restart": true, "slow": false, "cwd": "/a"});
    let (fed, name, arg) = feeds(Out::Status {
        payload: payload.clone(),
        turn: Turn::Some(json!({"running": true})),
        from_link: true,
    });
    assert_eq!(name, "status");
    assert_eq!(arg, json!({"payload": payload, "turn": {"running": true}}));
    assert_eq!(
        fed,
        vec![
            (
                "status",
                json!({"status": "error", "hostTurn": {"running": true}, "slow": false, "message": "boom",
                       "failure": {"message": "boom", "restart": true}}),
                true
            ),
            ("pageStatus", payload, true),
        ]
    );
    // No turn reading: no hostTurn at all; a held account reads as needs_account whatever the status.
    let (fed, _, arg) = feeds(Out::Status {
        payload: json!({"status": "ready", "needsAccount": true}),
        turn: Turn::Absent,
        from_link: false,
    });
    assert!(fed[0].1.get("hostTurn").is_none() && arg.get("turn").is_none());
    assert_eq!(fed[0].1["failure"], json!({"code": "needs_account"}));
    let (fed, _, arg) = feeds(Out::Status {
        payload: json!({"status": "ready"}),
        turn: Turn::Null,
        from_link: false,
    });
    assert_eq!(
        (
            fed[0].1["hostTurn"].clone(),
            fed[0].1["failure"].clone(),
            arg["turn"].clone()
        ),
        (Value::Null, Value::Null, Value::Null)
    );
}

#[test]
fn hands_the_pool_its_events_and_the_hosts_only_where_they_differ() {
    let public = vec![json!({"type": "agent_start"})];
    let (fed, name, _) = feeds(Out::Events {
        public: public.clone(),
        host: public.clone(),
    });
    assert_eq!(
        (name, fed),
        (
            "events",
            vec![("pageEvents", json!({"events": public}), false)]
        )
    );
    let host = vec![json!({"type": "agent_start", "hostTurn": 1})];
    let (fed, _, _) = feeds(Out::Events {
        public: public.clone(),
        host: host.clone(),
    });
    assert_eq!(fed[0].1, json!({"events": public, "host": host}));
}

#[test]
fn maps_each_event_to_the_pools_feeds() {
    let report = json!({"id":4,"opener":"parent","args":{"kind":"progress","text":"working"}});
    assert!(TAB_EVENT_NAMES.contains(&"workerReport"));
    let (fed, _, _) = feeds(event("workerReport", report.clone()));
    assert_eq!(fed, vec![("workerReport", report, false)]);
    let ask = json!({"method": "input", "id": "ask-1", "title": "Name?"});
    let (fed, name, _) = feeds(event("extensionUi", ask.clone()));
    assert_eq!(name, "extensionUi");
    assert_eq!(
        fed,
        vec![(
            "extensionUi",
            json!({"request": ask, "kinds": kinds_of(&ask)}),
            false
        )]
    );
    let (fed, _, _) = feeds(event("openAsks", json!([ask])));
    assert_eq!(
        fed[0],
        (
            "openAsks",
            json!({"requests": [ask], "kinds": [kinds_of(&ask)]}),
            false
        )
    );
    let (fed, _, _) = feeds(event(
        "promptResult",
        json!({"id": "p1", "agentInvoked": false, "sessionSettled": true}),
    ));
    assert_eq!(
        fed,
        vec![
            ("promptNoAgent", json!({"id": "p1"}), false),
            (
                "settle",
                json!({"settled": true, "frame": "prompt_result"}),
                false
            ),
        ]
    );
    let (fed, _, _) = feeds(event(
        "promptResult",
        json!({"id": "", "agentInvoked": false}),
    ));
    assert!(fed.is_empty());
    let (fed, _, _) = feeds(event("sessionSettled", Value::Null));
    assert_eq!(
        fed,
        vec![(
            "settle",
            json!({"settled": true, "frame": "session_settled"}),
            false
        )]
    );
    let (fed, _, _) = feeds(event("session", json!({"sessionId": "s1", "extra": 1})));
    assert_eq!(
        fed[0].1,
        json!({"sessionId": "s1", "sessionFile": null, "sessionName": null})
    );
    let (fed, _, _) = feeds(event(
        "sessionInfoUpdate",
        json!({"title": "T", "other": 1}),
    ));
    assert_eq!(fed[0].1, json!({"title": "T"}));
    let (fed, _, _) = feeds(event("viewEnded", json!({"ignored": true})));
    assert_eq!(fed, vec![("viewEnded", Value::Null, false)]);
    let (fed, _, _) = feeds(event("beforeResponse", Value::Null));
    assert_eq!(fed, vec![("pageFlush", Value::Null, false)]);
    let (fed, _, _) = feeds(event("subagentFrame", json!({"id": "a"})));
    assert_eq!(fed, vec![("pageSubagent", json!({"id": "a"}), false)]);
    // A shown tab's forwarded event goes to the page as well; one the pool does not read goes nowhere else.
    let (fed, name, arg) = feeds(event("bridge", json!({"x": 1})));
    assert_eq!((name, arg.clone()), ("bridge", json!({"x": 1})));
    assert_eq!(
        fed,
        vec![(
            "pageForward",
            json!({"key": "TAB_BRIDGE", "payload": {"x": 1}}),
            false
        )]
    );
    let (fed, name, _) = feeds(event("noSuchEvent", Value::Null));
    assert_eq!((fed.len(), name), (0, "event"));
}

#[test]
fn reads_a_sign_ins_loopback_callback_only_on_this_computer() {
    let authorize = |redirect: &str, state: &str| {
        let mut url = url::Url::parse("https://auth.example/authorize").unwrap();
        url.query_pairs_mut()
            .append_pair("redirect_uri", redirect)
            .append_pair("state", state);
        url.to_string()
    };
    let callback = crate::remotebytes::signin::loopback_callback(&authorize(
        "http://localhost:1455/auth/callback",
        "s1",
    ))
    .unwrap();
    assert_eq!(
        (
            callback.port,
            callback.path.as_str(),
            callback.state.as_str(),
            callback.hosts.clone()
        ),
        (
            1455,
            "/auth/callback",
            "s1",
            vec!["127.0.0.1".to_string(), "::1".to_string()]
        )
    );
    let callback =
        crate::remotebytes::signin::loopback_callback(&authorize("http://[::1]:8080/cb", "s"))
            .unwrap();
    assert_eq!(callback.hosts, vec!["::1".to_string()]);
    for (redirect, state) in [
        ("https://localhost:1455/cb", "s"),
        ("http://example.com:1455/cb", "s"),
        ("http://localhost/cb", "s"),
        ("http://localhost:1455/cb", ""),
    ] {
        assert!(
            crate::remotebytes::signin::loopback_callback(&authorize(redirect, state)).is_none(),
            "{redirect}"
        );
    }
}

#[test]
fn passes_on_only_a_known_tab_event_with_its_argument() {
    // No tab holds these: each is dropped without a panic, a malformed one included.
    for data in [
        json!({"rtab": "r1", "name": "status", "arg": {}}),
        json!({"rtab": "", "name": "status", "arg": {}}),
        json!({"rtab": "r1", "name": "status"}),
        json!({"rtab": "r1", "name": "nope", "arg": 1}),
        json!({"rtab": "r1", "name": "viewEnded"}),
        json!("junk"),
    ] {
        link_event(u64::MAX, &data);
    }
    assert!(TAB_EVENT_NAMES.contains(&"viewEnded") && TAB_EVENT_NAMES.contains(&"status"));
}

#[tokio::test]
async fn native_tab_binds_only_a_pinned_host_and_drops_its_events_on_close() {
    use crate::remote::devices;
    use crate::server::Scope;
    let dir = tempfile::tempdir().unwrap();
    let (events, _keep, mut frames) = Events::capture();
    let call = |params: Value| Call {
        params: serde_json::value::to_raw_value(&params).unwrap(),
        bin: None,
        scope: Scope::detached(),
        events: events.clone(),
    };
    let decode = |reply: Reply| serde_json::from_str::<Value>(reply.result.get()).unwrap();
    let identity = decode(
        crate::remote::load_identity(call(json!({"userData":dir.path()})))
            .await
            .unwrap(),
    );
    let codes = known_codes();
    for code in [
        "session_deleted",
        "session_folder_missing",
        "session_open_in_tab",
        "view_ended",
        "remote_limit_reached",
    ] {
        assert!(codes.contains(&code), "page missing {code}");
    }
    let opened = decode(
        devices::open(call(json!({
            "identity":identity["deviceId"], "userData":dir.path(),"appVersion":"1.0.0",
            "knownCodes":codes
        })))
        .await
        .unwrap(),
    );
    let devices = devices::instance(opened["devices"].as_u64().unwrap()).unwrap();
    let peer = "native-tab-pinned-host";
    let spawn =
        json!({"tab":"saved-child","device":peer,"cwd":"/work","kind":"agent","fresh":false});
    let attach = || devices.open_paired_tab(0, &spawn, &Value::Null, "en");
    assert_eq!(attach().unwrap_err().code, "remote_unknown_device");
    let link = || {
        devices.link_host(
            json!({"deviceId":peer,"name":"Studio"})
                .as_object()
                .unwrap()
                .clone(),
            &Map::new(),
            false,
        )
    };
    link();
    let client = devices.inner().clients[peer].id;
    let handle = attach().unwrap();
    let tab = entry_tab(handle).unwrap();
    assert_eq!(tab.device(), peer);
    assert_eq!(tab.rtab(), "saved-child");
    assert!(!tab.takes_commands());
    let event = json!({"rtab":"saved-child","name":"status","arg":{"status":"ready","statusPayload":{},"kind":"agent","cwd":"/real/work","processAlive":true,"omp":"a"}});
    link_event(u64::MAX, &event);
    assert_eq!(tab.status(), "asleep");
    // Begin waiting on the link, then deliver the host's ready status.
    tab.start();
    tokio::task::yield_now().await;
    link_event(client, &event);
    assert_eq!(tab.status(), "ready");
    assert_eq!(tab.cwd(), "/real/work");
    let logs: Vec<_> = std::iter::from_fn(|| frames.try_recv().ok())
        .map(|frame| serde_json::from_slice::<Value>(&frame.into_parts().0).unwrap())
        .filter(|frame| frame["event"] == "remote.tab.log")
        .collect();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0]["data"]["step"], "ready");
    assert_eq!(logs[0]["data"]["tab"], handle);
    devices.unlink(peer);
    link();
    let next = devices.inner().clients[peer].id;
    assert_ne!(next, client);
    let mut event = event;
    event["arg"]["cwd"] = json!("/after/reconnect");
    link_event(client, &event);
    assert_eq!(tab.cwd(), "/real/work");
    link_event(next, &event);
    assert_eq!(tab.cwd(), "/after/reconnect");
    tab.dispose();
    assert!(entry_tab(handle).is_err());
    let mut late = event;
    late["arg"]["status"] = json!("error");
    link_event(next, &late);
    assert_eq!(tab.status(), "ready");
    devices.dispose().await;
}
