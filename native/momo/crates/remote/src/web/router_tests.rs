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

#[test]
fn paired_phone_can_edit_remote_roles_but_never_administer_remote_accounts() {
    struct Phone(Mutex<Vec<String>>);
    impl Grants for Phone {
        fn grants(&self, device: &str) -> Option<Vec<String>> {
            (device == "phone").then(|| self.0.relock().clone())
        }
    }

    let phone = Arc::new(Phone(Mutex::new(vec!["workspace".into()])));
    let (events, _keep, mut frames) = Events::capture();
    let host = Host::new(
        1,
        events,
        serde_json::from_str(include_str!("desktop-policy.json")).unwrap(),
        phone.clone(),
        Arc::new(BlobStore::new(String::new(), 1000)),
        Arc::new(|| 0),
        true,
    );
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
