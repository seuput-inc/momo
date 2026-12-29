use super::*;

const BATCH: &str = "rpc:events";

#[test]
fn disk_full_push_projects_only_file_names_from_newer_cores() {
    let notice: DiskFullParams = serde_json::from_value(json!({
        "host": 7, "files": ["prefs.json"], "paths": ["/private/prefs.json"]
    }))
    .unwrap();
    assert_eq!(notice.host, 7);
    assert_eq!(json!(notice), json!({"files": ["prefs.json"]}));
}

#[derive(Deserialize)]
struct Item {
    ch: String,
    d: Option<String>,
}

#[derive(Deserialize)]
struct Row {
    pushed: Vec<Item>,
    out: Vec<Item>,
}

fn pushed(item: &Item) -> Arc<Pushed> {
    let data = item
        .d
        .clone()
        .map(|text| RawValue::from_string(text).expect("captured JSON"));
    Pushed::new(item.ch.clone(), data)
}

/// 300 queues captured from `coalesceEvents` (ws-router.ts before 8c): every frame's channel and data text.
#[test]
fn joins_and_merges_as_the_typescript_router_did() {
    let rows: Vec<Row> =
        serde_json::from_str(include_str!("router-captured.json")).expect("captured rows");
    assert_eq!(rows.len(), 300);
    for (index, row) in rows.iter().enumerate() {
        let queue: Vec<Arc<Pushed>> = row.pushed.iter().map(pushed).collect();
        let out = coalesce(&queue, BATCH);
        let got: Vec<(String, Option<String>)> = out
            .iter()
            .map(|item| {
                (
                    item.ch().to_owned(),
                    item.data_text(BATCH).map(|t| t.to_string()),
                )
            })
            .collect();
        let want: Vec<(String, Option<String>)> = row
            .out
            .iter()
            .map(|item| (item.ch.clone(), item.d.clone()))
            .collect();
        assert_eq!(got, want, "row {index}");
    }
}

#[test]
fn makes_a_joined_text_once_for_the_same_pushes() {
    let a = Pushed::new(
        BATCH.into(),
        Some(RawValue::from_string(r#"{"tabId":"a","payload":[{"type":"x"}]}"#.into()).unwrap()),
    );
    let b = Pushed::new(
        BATCH.into(),
        Some(RawValue::from_string(r#"{"tabId":"a","payload":[{"type":"y"}]}"#.into()).unwrap()),
    );
    let queue = vec![Arc::clone(&a), Arc::clone(&b)];
    let first = coalesce(&queue, BATCH)[0].data_text(BATCH).unwrap();
    let second = coalesce(&queue, BATCH)[0].data_text(BATCH).unwrap();
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(
        &*first,
        r#"{"tabId":"a","payload":[{"type":"x"},{"type":"y"}]}"#
    );
}

#[test]
fn reads_frames_as_the_schema_did() {
    let call = Frame::parse(r#"{"t":"inv","id":7,"ch":"c","a":[1,{"x":"\ud83d"}],"extra":1}"#);
    assert!(matches!(call, Some(Frame::Call { id: Some(7), .. })));
    assert!(matches!(
        Frame::parse(r#"{"t":"snd","ch":"c","a":[]}"#),
        Some(Frame::Call { id: None, .. })
    ));
    assert!(matches!(
        Frame::parse(r#"{"t":"ack","seq":3}"#),
        Some(Frame::Ack(3))
    ));
    assert!(matches!(
        Frame::parse(r#"{"t":"inv","id":2.0,"ch":"c","a":[]}"#),
        Some(Frame::Call { id: Some(2), .. })
    ));
    for junk in [
        "not json",
        r#"{"t":"nope"}"#,
        r#"{"t":"inv","id":"x","ch":"c","a":[]}"#,
        r#"{"t":"inv","id":-1,"ch":"c","a":[]}"#,
        r#"{"t":"inv","id":1.5,"ch":"c","a":[]}"#,
        r#"{"t":"inv","id":1,"ch":"","a":[]}"#,
        r#"{"t":"snd","ch":"c","a":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}"#,
        r#"{"t":"presence","visible":1}"#,
        r#"{"t":"ack"}"#,
        "[]",
    ] {
        assert!(Frame::parse(junk).is_none(), "{junk}");
    }
    let long = format!(r#"{{"t":"snd","ch":"{}","a":[]}}"#, "x".repeat(129));
    assert!(Frame::parse(&long).is_none());
}

#[test]
fn reads_a_repeated_key_as_json_parse_does_and_a_wide_frame_in_linear_time() {
    // The last value wins, at the place the key first had.
    assert!(matches!(
        Frame::parse(r#"{"t":"nope","ch":"c","a":[],"t":"snd"}"#),
        Some(Frame::Call { id: None, .. })
    ));
    let members: Members = serde_json::from_str(r#"{"a":1,"b":2,"a":3}"#).unwrap();
    let order: Vec<(&str, &str)> = members
        .members
        .iter()
        .map(|(key, value)| (key.as_str(), value.get()))
        .collect();
    assert_eq!(order, [("a", "3"), ("b", "2")]);
    // A page's frame holds up to 1 MB: one of short distinct keys (about 110 000 here) is read at once, where a
    // search of the keys before each key took about 6e9 comparisons.
    let mut wide = String::from(r#"{"t":"snd","ch":"c","a":[]"#);
    let mut n = 0;
    while wide.len() < 1_000_000 {
        wide.push_str(&format!(r#","k{n}":0"#));
        n += 1;
    }
    wide.push('}');
    let started = std::time::Instant::now();
    assert!(matches!(Frame::parse(&wide), Some(Frame::Call { .. })));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn keeps_mobile_web_preferences_on_the_computer() {
    let writes = |text: &str| writes_mobile_web(&serde_json::from_str(text).unwrap());
    assert!(writes(r#"{"key":"mobileWeb.enabled","value":true}"#));
    assert!(writes(r#"{"key":"MOBILEWEB.x"}"#));
    assert!(!writes(r#"{"key":"theme"}"#));
    assert!(!writes("{}"));
}

/// `TokenBucket` (rate-limit.ts before 8c): a burst, then the sustained rate, refilling with time up to the burst.
#[test]
fn lets_a_burst_through_then_the_sustained_rate() {
    let mut bucket = Bucket::new(0);
    let drain = |bucket: &mut Bucket, now: i64| (0..).take_while(|_| bucket.take(now)).count();
    assert_eq!(drain(&mut bucket, 0), 400);
    assert_eq!(drain(&mut bucket, 100), 20);
    assert_eq!(drain(&mut bucket, 60_100), 400);
}

struct Phone(Mutex<Vec<String>>);

impl Grants for Phone {
    fn grants(&self, device: &str) -> Option<Vec<String>> {
        (device == "phone").then(|| self.0.relock().clone())
    }
}

fn phone_host(id: u64, events: Events) -> (Arc<Host>, Arc<Phone>) {
    let phone = Arc::new(Phone(Mutex::new(vec!["workspace".into()])));
    let host = Host::new(
        id,
        events,
        serde_json::from_str(include_str!("desktop-policy.json")).unwrap(),
        phone.clone(),
        Arc::new(BlobStore::new(String::new(), 1000)),
        Arc::new(|| 0),
        true,
    );
    (host, phone)
}

#[test]
fn a_missed_stream_stays_due_until_the_page_received_its_recovery_hello() {
    for lose_hello in [false, true] {
        let (events, _keep, mut frames) = Events::capture();
        let (host, _phone) = phone_host(1, events);
        // Main echoes the request data after preparing the snapshot.
        let mut request = || loop {
            let message = frames.try_recv().expect("expected a resync request");
            let event: Value = serde_json::from_slice(message.parts().0).unwrap();
            if event["event"] == "web.resync" {
                break serde_json::from_value::<ConnParams>(event["data"].clone()).unwrap();
            }
        };
        let complete = |req: &ConnParams| host.resynced(req.conn, req.generation);
        let (sender, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let attach = |from: Option<&str>| {
            host.attach_conn("phone", Outbox::new(sender.clone()), from)
                .unwrap()
        };
        let frame = |inbox: &mut tokio::sync::mpsc::UnboundedReceiver<Outgoing>| {
            let Outgoing::Text(text) = inbox.try_recv().unwrap() else {
                panic!("expected a page frame")
            };
            serde_json::from_str::<Value>(&text).unwrap()
        };
        let stream = || host.deliver("phone", Some(Pushed::new(BATCH.into(), None)));
        let first = attach(None);
        complete(&request());
        let original = frame(&mut inbox);
        host.receive(first, r#"{"t":"presence","visible":false}"#);
        stream();
        host.receive(first, r#"{"t":"presence","visible":true}"#);
        host.receive(first, r#"{"t":"ping"}"#);
        assert_eq!(frame(&mut inbox)["t"], "pong");
        let wake = request();
        if lose_hello {
            complete(&wake);
            assert_eq!(frame(&mut inbox)["resumed"], false); // Written, lost in transit.
        }
        host.dispose(first);
        let cursor = original["connId"].as_str();
        let retry = attach(cursor);
        complete(&wake);
        assert!(inbox.try_recv().is_err());
        let delayed = request();
        // Replace the socket again before the reply. The page still offers its last received id.
        host.dispose(retry);
        let current = attach(cursor);
        let initial = request();
        complete(&delayed);
        assert!(inbox.try_recv().is_err());
        complete(&initial);
        assert_eq!(frame(&mut inbox)["resumed"], false);

        // A second miss on this same socket must not accept a delayed or duplicate completion.
        host.deliver("phone", None);
        let next = request();
        complete(&initial);
        assert!(inbox.try_recv().is_err());
        complete(&next);
        complete(&next);
        let recovered = frame(&mut inbox);
        assert_eq!(recovered["resumed"], false);
        stream();
        host.flush(&mut host.state(), current);
        assert_eq!(frame(&mut inbox)["seq"], 1);
        host.receive(current, r#"{"t":"ack","seq":1}"#);
        let latest = recovered["connId"].as_str().unwrap();
        host.retire("phone", latest);
        assert!(matches!(inbox.try_recv(), Ok(Outgoing::Close(..))));
        let resumed = attach(Some(latest));
        assert_eq!(frame(&mut inbox)["resumed"], true);
        assert!(inbox.try_recv().is_err());
        host.dispose(resumed);
    }
}

#[test]
fn paired_phone_can_edit_remote_roles_but_never_administer_remote_accounts() {
    let (events, _keep, mut frames) = Events::capture();
    let (host, phone) = phone_host(1, events);
    let (sender, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let conn = host
        .attach_conn("phone", Outbox::new(sender), None)
        .unwrap();
    while frames.try_recv().is_ok() {}
    let mut invoke = |channel: &str, args: Value, allowed: bool| {
        let request = json!([{"device":"studio","channel":channel,"args":args}]);
        host.receive(
            conn,
            &json!({"t":"inv","id":7,"ch":"remote:accounts","a":request}).to_string(),
        );
        if allowed {
            let frame = frames.try_recv().expect("forward to core");
            let (head, body) = frame.parts();
            let event: Value = serde_json::from_slice(head).unwrap();
            assert_eq!(event["event"], "web.call");
            assert_eq!(event["data"]["device"], "phone");
            assert_eq!(
                serde_json::from_slice::<Value>(body.unwrap()).unwrap(),
                request
            );
        } else {
            assert!(frames.try_recv().is_err(), "{channel} reached core");
            let Outgoing::Text(text) = inbox.try_recv().unwrap() else {
                panic!("expected refusal")
            };
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap()["e"]["code"],
                "web_forbidden"
            );
        }
    };
    invoke("accounts:list", json!([true]), true);
    invoke("orchestration:get", json!([]), true);
    // Which accounts a second computer's connectors use, with the grant the same list needs on this one.
    let list = || json!([{"action":"list"}]);
    invoke("trackers:command", json!([{"action":"state"}]), true);
    invoke("bot-connectors:command", list(), false);
    phone.0.relock().push("extensions-admin".into());
    for channel in ["bot-connectors:command", "mail-accounts:command"] {
        invoke(channel, list(), true);
        invoke(channel, json!([]), false);
    }
    for (channel, change) in [
        ("bot-connectors:command", json!([{"action":"importLinear"}])),
        (
            "bot-connectors:command",
            json!([{"action":"removeSlack","id":"slack-0123456789abcdef"}]),
        ),
        (
            "mail-accounts:command",
            json!([{"action":"remove","id":"a"}]),
        ),
        ("trackers:command", json!([{"action":"list"}])),
    ] {
        invoke(channel, change, false);
    }
    for read in ["usage:overview", "usage:history", "usage:refresh"] {
        invoke(read, json!([{}]), true);
    }
    let change = json!([{"config":{"worker":{"accountId":"a","modelId":"m","speed":"fast"}},"expectedRevision":2}]);
    invoke("orchestration:update", change.clone(), false);
    phone.0.relock().push("settings-write".into());
    invoke("orchestration:update", change, true);
    phone.0.relock().push("accounts-admin".into());
    for channel in crate::remote::devices::host_call::PAIRED_ACCOUNT_CHANNELS {
        if channel.starts_with("accounts:") && *channel != "accounts:list" {
            invoke(channel, json!([{}]), false);
        }
    }
    invoke("accounts:list", json!([{"apiKey":"private"}]), false);
    for channel in [
        "accounts.resolveSession",
        "remote:accounts",
        "tabs:set-selection",
        "unknown",
    ] {
        invoke(channel, json!([]), false);
    }
    phone.0.relock().clear();
    invoke("orchestration:get", json!([]), false);
}

#[test]
fn home_repo_web_calls_enforce_operation_grants_before_forwarding() {
    let (events, _keep, mut frames) = Events::capture();
    let (host, phone) = phone_host(2, events);
    let (sender, mut inbox) = tokio::sync::mpsc::unbounded_channel();
    let conn = host
        .attach_conn("phone", Outbox::new(sender), None)
        .unwrap();
    while frames.try_recv().is_ok() {}
    let mut invoke = |channel: &str, args: Value, allowed: bool| {
        host.receive(
            conn,
            &json!({"t":"inv","id":7,"ch":channel,"a":args}).to_string(),
        );
        if allowed {
            let frame = frames.try_recv().expect("forward to core");
            let (head, body) = frame.parts();
            let event: Value = serde_json::from_slice(head).unwrap();
            assert_eq!(event["event"], "web.call");
            assert_eq!(event["data"]["device"], "phone");
            assert_eq!(event["data"]["ch"], channel);
            assert_eq!(event["data"]["connId"], host.state().conns[&conn].conn_id);
            assert_eq!(
                serde_json::from_slice::<Value>(body.unwrap()).unwrap(),
                args
            );
        } else {
            assert!(frames.try_recv().is_err(), "{channel} reached core");
            let Outgoing::Text(text) = inbox.try_recv().unwrap() else {
                panic!("expected refusal")
            };
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap()["e"]["code"],
                "web_forbidden"
            );
        }
    };
    let read = "home-repo:read";
    let save = "home-repo:save";
    let manage = "home-repo:manage";
    let change = json!([{"opId":"one","path":"index.md","expectedBlob":null,"markdown":"hello"}]);
    invoke(read, json!([{"op":"search","query":"momo"}]), true);
    invoke(read, json!([{"op":"health"}]), true);
    invoke(read, json!([{"op":"runRefactor"}]), false);
    invoke(manage, json!([{"op":"runRefactor"}]), false);
    invoke(read, json!([{"op":"repositories"}]), false);
    invoke(manage, json!([{"op":"sync"}]), false);
    invoke(save, change.clone(), false);
    phone.0.relock().push("accounts-admin".into());
    invoke(read, json!([{"op":"repositories"}]), true);
    invoke(manage, json!([{"op":"runRefactor"}]), false);
    invoke(manage, json!([{"op":"sync"}]), false);
    invoke(save, change.clone(), false);
    phone.0.relock().push("host-admin".into());
    invoke(manage, json!([{"op":"sync"}]), true);
    invoke(manage, json!([{"op":"revert"}]), true);
    invoke(manage, json!([{"op":"runRefactor"}]), true);
    invoke(save, change.clone(), true);
    for op in [
        "grant",
        "create",
        "connect",
        "organize",
        "disconnect",
        "curator",
        "unknown",
    ] {
        invoke(manage, json!([{"op":op}]), false);
        invoke(read, json!([{"op":op}]), false);
    }
    invoke("home-repo:changed", json!([{}]), false);
    for args in [
        json!([]),
        json!([null]),
        json!([{}, {}]),
        json!([{"op":null}]),
    ] {
        invoke(save, args, false);
    }
    *phone.0.relock() = vec!["host-admin".into(), "accounts-admin".into()];
    invoke(read, json!([{"op":"health"}]), false);
    invoke(manage, json!([{"op":"runRefactor"}]), false);
    invoke(read, json!([{"op":"repositories"}]), false);
    invoke(save, change, false);
    invoke(manage, json!([{"op":"sync"}]), false);
}

#[test]
fn home_repo_web_identity_rechecks_login_node_expiry_and_blocks() {
    use crate::web::devices::{Devices, MemoryBlocks, MemoryDevices, NewDevice};

    let (mut record, _) = MemoryDevices::default().create(
        NewDevice {
            name: "Phone".into(),
            user_agent: "test".into(),
            tailscale_login: Some("owner".into()),
            node_id: Some("mobile".into()),
            public_key: None,
            grants: vec!["workspace".into()],
        },
        1,
    );
    let users = ["Owner".to_owned()];
    let allowed = MemoryBlocks::default();
    assert!(home_repo_user(&record, &users, &allowed, 2));
    assert!(!home_repo_user(&record, &[], &allowed, 2));
    assert!(!home_repo_user(&record, &users, &allowed, i64::MAX));
    for (scope, id) in [("node", "node:mobile"), ("login", "login:owner")] {
        let blocks = MemoryBlocks::from_json(&json!({"v":1,"blocked":[{
            "scope":scope,"id":id,"name":"Phone","tailscaleLogin":"owner","blockedAt":2
        }]}));
        assert!(!home_repo_user(&record, &users, &blocks, 2));
    }
    record.node_id = None;
    assert!(!home_repo_user(&record, &users, &allowed, 2));
}

#[test]
fn home_repo_changes_stay_with_the_authorized_live_page() {
    let (events, _keep, _frames) = Events::capture();
    let (host, phone) = phone_host(u64::MAX - 1102, events);
    let win = i64::MIN + 1102;
    let page = || {
        let (sender, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        let conn = host
            .attach_conn("phone", Outbox::new(sender), None)
            .unwrap();
        host.resynced(conn, 0);
        let Outgoing::Text(hello) = inbox.try_recv().unwrap() else {
            panic!("expected hello")
        };
        let id = serde_json::from_str::<Value>(&hello).unwrap()["connId"]
            .as_str()
            .unwrap()
            .to_owned();
        (conn, id, inbox)
    };
    let (first, id, mut inbox) = page();
    let (second, other, mut sibling) = page();
    hosts().insert(host.host, host.clone());
    WINDOWS.relock().insert(win, (host.host, "phone".into()));
    let caller: crate::ipc::Caller = serde_json::from_value(json!({
        "key":format!("c{id}"),"window":win,"connId":id,"nativeWindow":false,"deviceId":"phone"
    }))
    .unwrap();
    assert!(home_repo_page(&caller).is_some());
    let mut forged = caller.clone();
    forged.conn_id = Some(other);
    assert!(home_repo_page(&forged).is_none());
    forged = caller.clone();
    forged.device_id = Some("tablet".into());
    assert!(home_repo_page(&forged).is_none());

    let changed = "home-repo:changed";
    let event = json!({
        "binding":"a".repeat(64),"generation":1,"head":null,"sync":"clean",
        "pendingProposals":0,"indexReady":true
    });
    let deliver =
        |value: &Value| deliver_connection(&id, changed, serde_json::to_vec(value).unwrap());
    let flush = || {
        let mut state = host.state();
        host.flush(&mut state, first);
        host.flush(&mut state, second);
    };
    deliver_window(win, changed, serde_json::to_vec(&event).unwrap());
    for (key, value) in [
        ("markdown", "body"),
        ("error", "sensitive detail"),
        ("head", "private"),
    ] {
        let mut invalid = event.clone();
        invalid[key] = json!(value);
        assert!(deliver(&invalid));
    }
    flush();
    assert!(inbox.try_recv().is_err());
    assert!(sibling.try_recv().is_err());
    assert!(deliver(&event));
    phone.0.relock().clear();
    flush();
    assert!(inbox.try_recv().is_err());
    assert!(deliver(&event));
    phone.0.relock().push("workspace".into());
    flush();
    assert!(inbox.try_recv().is_err());
    assert!(deliver(&event));
    flush();
    let Outgoing::Text(text) = inbox.try_recv().unwrap() else {
        panic!("expected change")
    };
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"t":"evt","seq":1,"ch":changed,"d":event})
    );
    assert!(sibling.try_recv().is_err());
    let duplicate =
        event
            .to_string()
            .replacen('{', r#"{"error":"sensitive detail","error":"offline","#, 1);
    assert!(deliver_connection(&id, changed, duplicate.into_bytes()));
    flush();
    let Outgoing::Text(text) = inbox.try_recv().unwrap() else {
        panic!("expected change")
    };
    assert!(!text.contains("sensitive detail"));
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap()["d"]["error"],
        "offline"
    );
    // A late read response has no fallback to another page of this phone.
    host.receive(
        first,
        r#"{"t":"inv","id":1,"ch":"home-repo:read","a":[{"op":"tree"}]}"#,
    );
    let call = host.state().next_call;
    assert!(host.state().calls.contains_key(&call));
    host.finish(&mut host.state(), first);
    host.answered(call, Answer::Value(Some(br#"{"documents":[]}"#.to_vec())));
    assert!(inbox.try_recv().is_err());
    assert!(home_repo_page(&caller).is_none());
    assert!(!deliver(&event));
    flush();
    assert!(sibling.try_recv().is_err());
    host.finish(&mut host.state(), second);
    WINDOWS.relock().remove(&win);
    hosts().remove(&host.host);
}
