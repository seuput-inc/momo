use super::*;
use crate::agentctl::{journal::system_clock, service::Files};
use crate::ports::Port;
use crate::remote::devices::{self, routes::Loopback};
use std::cell::Cell;
use std::fs;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

#[test]
fn charge_uses_the_journals_item_key_and_never_the_current_connection_for_a_retry() {
    let item = |key: &str| json!({"action":"item","id":"i","answer":{"choice":1},"requestId":key});
    let key = "🐈".repeat(200);
    let a = reservation(&item(&format!("\u{2003}{key}extra")), "old:1", 1).unwrap();
    assert_eq!(a, reservation(&item(&key), "new:1", 1).unwrap());
    assert!(a.1);
    assert_eq!(
        reservation(&item("\u{2003} "), "old:2", 1),
        Some(("old:2".to_owned(), false))
    );
    assert_eq!(
        reservation(
            &json!({"action":"create","kickoff":"\u{2003}"}),
            "ignored",
            1
        ),
        None
    );
    let room = json!({"action":"roomAsk","id":"r","mailId":"m"});
    let first = reservation(&room, "first", 1).unwrap();
    assert_eq!(Some(first.clone()), reservation(&room, "retry", 1));
    assert!(!first.1);
    // Asked again with the whole room it is another request, and that one is charged once too.
    let ask =
        |whole: bool| json!({"action":"roomAsk","id":"r","mailId":"m","chat":null,"whole":whole});
    assert_eq!(Some(first.clone()), reservation(&ask(false), "first", 1));
    let anew = reservation(&ask(true), "first", 1).unwrap();
    assert_ne!(anew, first);
    assert_eq!(Some(anew), reservation(&ask(true), "retry", 1));
    // A post in a group here is charged by who it asks, once for one post however often it is sent.
    let post = |text: &str| json!({"action":"roomPost","id":"r","messageId":"m","text":text});
    let posted = reservation(&post("hi"), "first", 2).unwrap();
    assert_eq!(Some(posted.clone()), reservation(&post("hi"), "retry", 2));
    assert!(posted.1);
    assert_ne!(
        reservation(&post("other"), "retry", 2),
        Some(posted.clone())
    );
    assert_ne!(reservation(&post("hi"), "retry", 3), Some(posted));
    assert_eq!(reservation(&post("hi"), "first", 0), None);
}

#[tokio::test]
async fn peer_bot_mutations_use_the_host_registry_and_the_durable_quota_receipts() {
    use crate::agentctl::service::desktop::PORT;
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (events, tx, rx) = Events::capture();
    let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
    let _fixture = sessions::Fixture::new(profile, events.clone(), tx, rx, wire.id);
    let peer = wire.peer.clone();
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":peer, "limits":{"requestsPerDay":2}}))
        .unwrap();
    let port = Port::open(&events, PORT, Default::default()).unwrap();
    let files = Files {
        bots: Some(profile.join("bots.json")),
        bots_root: Some(profile.join("bots")),
        items: Some(profile.join("items.json")),
        ..Default::default()
    };
    let control = AgentControl::new(
        port,
        Default::default(),
        &files,
        Default::default(),
        system_clock(),
    )
    .unwrap();
    control.host.port().test_attach(|method, args| {
        let result = notify(method, &args);
        Box::pin(async move { Ok(result) })
    });
    service::test_register(PORT, control.clone());
    struct Unregister;
    impl Drop for Unregister {
        fn drop(&mut self) {
            if let Ok(c) = service::instance(PORT) {
                c.host.port().close();
            }
            service::test_unregister(PORT);
        }
    }
    let _cleanup = Unregister;
    let before = wire.request("host.bots.list", json!({})).await;
    assert_eq!(before["result"]["state"]["bots"], json!([]));
    let items = wire
        .request(
            items_feed::PEER_QUERY,
            json!({"action":"itemsFeed","protocol":2}),
        )
        .await;
    assert_eq!(items["result"]["kind"], "seed");
    const COMMAND: &str = "host.bots.command";
    let folder = wire
        .request(
            COMMAND,
            json!({"request":{"action":"createFolder","name":""}}),
        )
        .await;
    assert_eq!(folder["result"]["peerCreate"], true);
    let refused = wire
        .request(
            COMMAND,
            json!({"request":{"action":"create","name":"Bot","folder":"elsewhere","kickoff":"Go"}}),
        )
        .await;
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("[bot_create_refused] ")
    );
    assert!(control.bots().all().is_empty());

    let request = json!({"request":{"action":"create","name":"Bot","kickoff":"Go"}});
    let first = wire.request_id(500, COMMAND, request.clone()).await;
    assert_eq!(first["ok"], true, "{first}");
    let whole = &first["result"];
    let duplicate = wire.request_id(500, COMMAND, request.clone()).await;
    assert_eq!(duplicate["error"]["code"], "quota_duplicate");
    let change = wire.event("host.bots.changed").await;
    assert_eq!(change["base"], before["result"]["version"]);
    assert_eq!(change["version"], whole["version"]);
    assert_eq!(
        wire.event("host.bots.itemsV2Changed").await,
        json!({"protocol":2})
    );
    assert_eq!(whole["state"]["bots"].as_array().unwrap().len(), 1);
    let row = &whole["state"]["bots"][0];
    assert_eq!(row["peerPending"], "home");
    assert!(row.get("creationReceipt").is_none());
    let rates = wire
        .request(
            items_feed::PEER_QUERY,
            json!({"protocol":2,"action":"botRates","bot":row["id"]}),
        )
        .await;
    assert_eq!(
        rates["result"],
        json!({"protocol":2,"bot":row["id"],"workers":[]})
    );
    let changed = wire
        .request(
            items_feed::PEER_CHANGE,
            json!({"action":"itemsOpened","id":row["id"]}),
        )
        .await;
    assert_eq!(changed["result"], json!({}), "{changed}");
    let unlisted = wire.request("host.bots.unlist", json!({})).await;
    assert_eq!(unlisted["ok"], true);
    {
        let svc = active().unwrap();
        let readers = svc.bots.readers.relock();
        assert!(!readers.legacy.contains(&wire.link));
        assert!(readers.feeds.contains(&wire.link));
    }
    let access = wire
        .request(
            COMMAND,
            json!({"request":{"action":"access","id":row["id"]}}),
        )
        .await;
    assert_eq!(access["result"]["undecided"], false, "{access}");
    assert_eq!(access["result"]["hostMcp"], Value::Null);
    assert!(access["result"]["peers"].is_array(), "{access}");
    let identity =
        json!({"cwd":row["folder"],"sessionId":"home","sessionPath":profile.join("home.jsonl")});
    let sent = Cell::new(false);
    let inspect = |method, params: Value| {
        let mut reply = json!({});
        match method {
            "agent_control.bot_home_observation" => {
                reply = identity.clone();
                if params["id"].is_string() {
                    reply["journaled"] = json!(sent.get());
                    reply["queued"] = json!(false);
                }
            }
            "agent_control.bot_home_persist" => {
                assert_eq!(params, identity);
                fs::write(profile.join("home.jsonl"), identity.to_string()).unwrap();
            }
            "agent_control.bot" => assert_eq!(params["expectedHome"], identity),
            "agent_control.mail" => {
                assert_eq!(params["details"]["peerBotHome"]["botId"], row["id"]);
                assert_eq!(params["details"]["quotaRecipient"]["sessionId"], "home");
                assert!(!sent.replace(true));
            }
            _ => panic!("unexpected bridge method"),
        }
        std::future::ready(Ok(reply))
    };
    let state = State::default();
    state
        .visit(&control, profile, "other", &inspect)
        .await
        .unwrap();
    assert!(!sent.get());
    state
        .visit(&control, profile, &peer, &inspect)
        .await
        .unwrap();
    assert!(sent.get());
    assert_eq!(
        control.bots_share()["state"]["bots"][0]["peerPending"],
        "kickoff"
    );
    for _ in 0..2 {
        state
            .visit(&control, profile, &peer, &inspect)
            .await
            .unwrap();
    }
    assert!(
        control.bots_share()["state"]["bots"][0]
            .get("peerPending")
            .is_none()
    );
    let home = wire.request("host.bots.home", json!({"name":"Bot"})).await;
    assert_eq!(home["result"]["path"], identity["sessionPath"], "{home}");
    let limited = wire.request(COMMAND, request).await;
    assert_eq!(limited["error"]["code"], "remote_limit_reached");
    let blank = json!({"request":{"action":"create","name":"Blank"}});
    for _ in 0..2 {
        let result = wire.request_id(501, COMMAND, blank.clone()).await;
        assert_eq!(result["ok"], true, "{result}");
    }
    assert_eq!(control.bots().all().len(), 2);
    item_answer_replay(&mut wire, &control, row, &identity).await;
    wire.revoke();
    let revoked = wire
        .request(COMMAND, json!({"request":{"action":"get"}}))
        .await;
    assert_eq!(revoked["error"]["code"], "remote_blocked");
}

// Only one request left. Retrying an answer on the other protocol must reach
// the same receipt, while any other key must be refused before dispatch.
async fn item_answer_replay(
    wire: &mut Loopback,
    control: &AgentControl,
    row: &Value,
    home: &Value,
) {
    use crate::agentctl::journal::items::{ItemQuestion, ItemRecord};
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":wire.peer, "limits":{"requestsPerDay":3}}))
        .unwrap();
    let mut item = ItemRecord {
        id: "question".into(),
        bot: row["id"].as_str().unwrap().into(),
        session: home["sessionPath"].as_str().unwrap().into(),
        title: "Day".into(),
        status: "needs_you".into(),
        question: Some(ItemQuestion {
            text: "Which day?".into(),
            options: vec!["Monday".into(), "Tuesday".into()],
            ..Default::default()
        }),
        version: 1,
        ..Default::default()
    };
    item.event(
        "2026-11-28T12:00:00.000Z",
        "bot",
        "asked",
        Some("Which day?"),
    );
    let item = control.items().add(item).unwrap();
    let question = item.question.unwrap().id;
    let mut request = json!({"action":"item","id":item.id,"requestId":"one",
        "answer":{"question":question,"choice":1}});
    let first = wire
        .request("host.bots.command", json!({"request":request}))
        .await;
    assert_eq!(
        first["result"]["state"]["items"][0]["status"], "working",
        "{first}"
    );
    let replay = wire.request(items_feed::PEER_CHANGE, request.clone()).await;
    assert_eq!(replay["result"], json!({}), "{replay}");
    request["requestId"] = json!("two");
    let next = wire.request(items_feed::PEER_CHANGE, request).await;
    assert_eq!(next["error"]["code"], "remote_limit_reached", "{next}");
    let store = control.items();
    let row = store.get(&item.id).unwrap();
    assert_eq!(
        row.events.iter().filter(|e| e.kind == "answered").count(),
        1
    );
}

/// A group of the paired computer over the real link: its core, this computer's hub with the quota ledger, and this
/// computer's core. A question whose chat is gone here is asked again with the whole room, arrives and counts once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_groups_question_that_begins_anew_arrives_and_is_charged_once() {
    use crate::agentctl::service::desktop::PORT;
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let (dir, device_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let profile = dir.path();
    let (events, tx, rx) = Events::capture();
    let wire = Loopback::open(profile, events.clone(), web::peer_request).await;
    let _fixture = sessions::Fixture::new(profile, events.clone(), tx, rx, wire.id);
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":wire.peer, "limits":{"requestsPerDay":2}}))
        .unwrap();
    fs::write(
        profile.join("accounts.json"),
        json!({ "version": 2, "revision": 1, "accounts": [{
            "id": "omp", "kind": "omp", "backend": { "kind": "omp" }, "label": "omp", "enabled": true,
            "storageSpec": { "kind": "omp_profile", "isolated": true, "relative_dir": "omp/test" },
            "identity": { "email": "fixture", "planTier": "fixture" },
            "status": { "state": "ready" }, "createdAtMs": 1, "updatedAtMs": 1,
        }] })
        .to_string(),
    )
    .unwrap();
    let core = |port: u64, root: &Path| {
        let files = Files {
            bots: Some(root.join("bots.json")),
            bots_root: Some(root.join("bots")),
            items: Some(root.join("items.json")),
            ..Default::default()
        };
        let port = Port::open(&events, port, Default::default()).unwrap();
        let (caps, tuning) = Default::default();
        AgentControl::new(port, caps, &files, tuning, system_clock()).unwrap()
    };
    // This computer: Rex, whose chats are made and reached by a fake main that keeps the mails.
    static MAILS: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    static MADE: AtomicU64 = AtomicU64::new(0);
    let host = core(PORT, profile);
    host.host.port().test_attach(|method, args| {
        let reply = match method {
            "bots.stockHomes" => json!([]),
            "bots.createHome" => {
                let id = format!("rex-{}", MADE.fetch_add(1, Ordering::Relaxed));
                let folder = Path::new(args["cwd"].as_str().unwrap());
                json!({ "path": folder.join(format!("{id}.jsonl")), "id": id })
            }
            // Each chat is a tab named after it.
            "reach" => args["sessionPath"].clone(),
            "roomMedia" => json!({ "images": [], "note": "" }),
            "mail" => {
                MAILS.relock().push(args);
                json!({ "duplicate": false, "journaled": true })
            }
            _ => notify(method, &args),
        };
        Box::pin(async move { Ok(reply) })
    });
    service::test_register(PORT, host.clone());
    struct Unregister;
    impl Drop for Unregister {
        fn drop(&mut self) {
            if let Ok(c) = service::instance(PORT) {
                c.host.port().close();
            }
            service::test_unregister(PORT);
        }
    }
    let _cleanup = Unregister;
    let make = json!({"action":"create","name":"Rex"});
    host.bots_command(make).await.unwrap();
    let rex = host.bots().all()[0].id.clone();
    host.bots().change(&rex, |bot| {
        bot.all_paired = Some(false);
        bot.reach = vec!["other".into()];
    });
    // The paired computer: its core asks over the link.
    let device = core(PORT - 1, device_dir.path());
    static LINK: tokio::sync::Mutex<Option<Loopback>> = tokio::sync::Mutex::const_new(None);
    static REFUSED: Mutex<Vec<Value>> = Mutex::new(Vec::new());
    *LINK.lock().await = Some(wire);
    device.host.port().test_attach(|method, args| {
        let asks = method == "botsCommand";
        Box::pin(async move {
            if !asks {
                return Ok(Value::Null);
            }
            let request = json!({ "request": args["request"] });
            let mut link = LINK.lock().await;
            let link = link.as_mut().unwrap();
            let answer = link.request("host.bots.command", request).await;
            if answer["ok"] == true {
                return Ok(answer["result"].clone());
            }
            let error = &answer["error"];
            REFUSED.relock().push(error["code"].clone());
            let text = |key: &str| error[key].as_str().unwrap_or("").to_owned();
            Err(Fault::new(text("code"), text("message")))
        })
    });
    device.bots_remote(&json!({
        "device": "host", "name": "Mini", "online": true, "change": host.bots_share(),
    }));
    let make = json!({"action":"roomCreate","name":"Team","bots":[rex]});
    let state = device.bots_command(make).await.unwrap();
    let room = state["rooms"][0]["id"].as_str().unwrap().to_owned();
    let ask = async |text: &str| {
        let post = json!({"action":"roomPost","id":room,"text":text});
        device.bots_command(post).await.unwrap();
        for _ in 0..2_000 {
            let turn = {
                let rooms = device.rooms();
                rooms.find(&room).unwrap().messages.last().unwrap().turns[0].clone()
            };
            if turn.delivered || !turn.open() {
                return turn;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        panic!("never asked: {text}");
    };
    let first = ask("The code is 42").await;
    assert!(first.delivered, "{first:?}");
    // Its turn ends, and the group is stopped: nothing holds the next question back.
    let went = MAILS.relock()[0]["details"]["itemSession"].clone();
    let world = json!({
        "enabled": true, "manageEnabled": true, "scheduleDevices": [""], "windowOf": {},
        "tabs": [{
            "tabId": went, "title": "Rex", "cwd": "/rex", "sessionPath": went, "status": "ready", "busy": false,
            "lastRun": { "id": 1, "stopReason": "stop" },
        }],
    });
    crate::ports::apply_state(host.host.port(), 1, &world.to_string()).unwrap();
    let stop = json!({"action":"roomStop","id":room});
    device.bots_command(stop.clone()).await.unwrap();
    // Its chat is deleted here. The next question finds none and needs the room from its start.
    host.bots().forget_sessions(|_, _| true);
    let second = ask("And now?").await;
    assert!(second.delivered, "{second:?} {:?}", REFUSED.relock());
    assert!(REFUSED.relock().is_empty());
    {
        let mails = MAILS.relock();
        assert_eq!(mails.len(), 2, "each question arrived once: {mails:?}");
        assert_ne!(
            mails[0]["details"]["itemSession"],
            mails[1]["details"]["itemSession"]
        );
        let told = mails[1]["content"].to_string();
        assert!(
            told.contains("And now?") && told.contains("The code is 42"),
            "{told}"
        );
    }
    // Two questions were charged, no more and no less: the day's two are used up.
    device.bots_command(stop).await.unwrap();
    let third = ask("One more?").await;
    assert_eq!(third.state, "failed");
    assert_eq!(*REFUSED.relock(), [json!("remote_limit_reached")]);
    assert_eq!(MAILS.relock().len(), 2);
    device.host.port().close();
    LINK.lock().await.take();
}

/// A paired computer makes, watches, writes in and deletes a group kept here over the real link. Its post is charged
/// once for the bots here that it asks, a post sent again is not, and one that is refused is neither kept nor charged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_computers_changes_to_a_group_here_are_charged_by_whom_they_ask() {
    use crate::agentctl::service::desktop::PORT;
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let (events, tx, rx) = Events::capture();
    let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
    let _fixture = sessions::Fixture::new(profile, events.clone(), tx, rx, wire.id);
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":wire.peer, "limits":{"requestsPerDay":1}}))
        .unwrap();
    let files = Files {
        bots: Some(profile.join("bots.json")),
        bots_root: Some(profile.join("bots")),
        items: Some(profile.join("items.json")),
        ..Default::default()
    };
    let port = Port::open(&events, PORT, Default::default()).unwrap();
    let (caps, tuning) = Default::default();
    let host = AgentControl::new(port, caps, &files, tuning, system_clock()).unwrap();
    host.host.port().test_attach(|method, args| {
        let reply = notify(method, &args);
        Box::pin(async move { Ok(reply) })
    });
    service::test_register(PORT, host.clone());
    struct Unregister;
    impl Drop for Unregister {
        fn drop(&mut self) {
            if let Ok(c) = service::instance(PORT) {
                c.host.port().close();
            }
            service::test_unregister(PORT);
        }
    }
    let _cleanup = Unregister;
    let make = json!({"action":"create","name":"Rex"});
    host.bots_command(make).await.unwrap();
    let rex = host.bots().all()[0].id.clone();
    host.bots().change(&rex, |bot| {
        bot.home = Some("/s/rex.jsonl".into());
        bot.all_paired = Some(false);
        bot.reach.clear();
    });
    // A device field in a payload cannot substitute for the registered connection.
    let home = json!({"name":"Rex","fromBot":true,"device":wire.peer});
    for (method, payload) in [
        ("host.bots.home", home.clone()),
        (
            "host.bots.command",
            json!({"request":{"action":"roomPost","device":wire.peer,"text":"Go"}}),
        ),
    ] {
        let unknown = super::request(
            events.clone(),
            "unpaired".into(),
            method.into(),
            payload,
            devices::routes::WireRequest {
                link: 0,
                key: "unknown".into(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(unknown.code, "cancelled");
    }
    let paired = wire.request("host.bots.home", home).await;
    assert_eq!(paired["result"]["path"], "/s/rex.jsonl", "{paired}");
    let mut ask = async |request: Value| {
        wire.request("host.bots.command", json!({ "request": request }))
            .await
    };
    let made = ask(json!({"action":"roomCreate","name":"Team","bots":[rex]})).await;
    let room = made["result"]["room"].as_str().expect("a room").to_owned();
    let post = |id: &str| json!({"action":"roomPost","id":room,"text":"Go","messageId":id});
    let kept = || host.rooms().find(&room).unwrap().messages.len();
    // What a post cannot hold is refused before it is charged: the day's one request is still there for the next.
    let with = |key: &str, value: Value| {
        let mut request = post("m0");
        request[key] = value;
        request
    };
    for (request, reason) in [
        (with("text", json!("x".repeat(20_001))), "at most 20000"),
        (with("text", json!(" ")), "needs text or a file"),
        (
            with("attachments", json!(vec![json!({"path":"/x"}); 100])),
            "files",
        ),
    ] {
        let refused = ask(request).await;
        let message = refused["error"]["message"].as_str().unwrap_or("");
        assert!(message.contains(reason), "{refused}");
    }
    assert_eq!(kept(), 0);
    for _ in 0..2 {
        let posted = ask(post("m1")).await;
        assert_eq!(posted["result"]["room"], json!(room), "{posted}");
    }
    assert_eq!(kept(), 1, "one post, however often it is sent");
    let limited = ask(post("m2")).await;
    assert_eq!(limited["error"]["code"], "remote_limit_reached");
    assert_eq!(kept(), 1);
    // Reading along costs nothing.
    let watched = ask(json!({"action":"roomWatch","id":room,"on":true,"number":1})).await;
    assert_eq!(watched["result"], json!({}), "{watched}");
    let seen = ask(json!({"action":"roomSeen","id":room,"seq":1})).await;
    assert_eq!(seen["result"]["room"], json!(room), "{seen}");
    let live = wire.event("host.bots.roomLive").await;
    assert_eq!(
        (&live["room"], &live["reset"]),
        (&json!(room), &json!(true))
    );
    let feed = json!({"action":"itemsFeed","protocol":2});
    let feed = wire.request(items_feed::PEER_QUERY, feed).await;
    let shared = &feed["result"]["rooms"][0];
    assert_eq!(shared["roster"], json!([{ "id": rex, "name": "Rex" }]));
    assert_eq!(shared["messages"][0]["id"], "m1");
    let gone = json!({"request":{"action":"roomDelete","id":room}});
    let gone = wire.request("host.bots.command", gone).await;
    assert_eq!(gone["ok"], true, "{gone}");
    assert!(host.rooms().all().is_empty());

    // Loopback pairs the incoming peer only. The limit change refreshes
    // bots_state, which forgets copies without a reverse host record.
    use crate::remote::store;
    let mut source = store::open(profile, store::Kind::Peers)
        .relock()
        .get(&wire.peer)
        .unwrap();
    source.insert("addresses".into(), json!([]));
    store::open(profile, store::Kind::Hosts)
        .relock()
        .put(source)
        .unwrap();

    // Spend the second slot on a folder question while this host is waiting
    // for the group's current listing. The first post still owns its slot.
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":wire.peer,"limits":{"requestsPerDay":2}}))
        .unwrap();
    host.bots_remote(&json!({"device":wire.peer,"online":false,
        "change":{"version":"1","state":{"bots":[],"items":[]}}}));
    let question = json!({"action":"roomAsk","id":rex,"room":"other","mailId":"pending",
        "chat":null,"whole":true,"text":"inspect","files":[null],"fromOwner":true,
        "groupFolders":{"author":"owner","receipts":["receipt"]}});
    let mut send = async |request: Value| {
        wire.request("host.bots.command", json!({"request":request}))
            .await
    };
    let waiting = send(question.clone()).await;
    assert_eq!(
        waiting["error"]["code"], "room_wait_for_roster",
        "{waiting}"
    );
    for (field, value) in [
        ("id", json!("another")),
        ("text", json!("different")),
        ("whole", json!(false)),
        (
            "groupFolders",
            json!({"author":"owner","receipts":["changed"]}),
        ),
    ] {
        let mut changed = question.clone();
        changed[field] = value;
        let refused = send(changed).await;
        assert_eq!(refused["error"]["code"], "invalid_params", "{refused}");
    }
    let mut next = question.clone();
    next["mailId"] = json!("another");
    assert_eq!(send(next).await["error"]["code"], "remote_limit_reached");
    let again = send(question.clone()).await;
    assert_eq!(again["error"]["code"], "room_wait_for_roster", "{again}");
    host.bots().change(&rex, |bot| bot.paused = true);
    let denied = send(question.clone()).await;
    assert_eq!(denied["error"]["code"], "tool_error", "{denied}");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("paused")
    );
    assert_eq!(send(question).await["error"]["code"], "quota_duplicate");
}

/// The files a bot names in a group (`~bots::<id>`) are read on its own computer, by a page there and by a paired
/// computer with access to its files, whatever tabs either shows. Nothing is listed or changed through that name.
#[tokio::test]
async fn reading_files_named_by_a_bot_still_requires_device_access() {
    use crate::agentctl::service::a2ui::snapshot_images;
    use crate::agentctl::service::desktop::PORT;
    use crate::fs::workspace::{FILE_PREVIEW, READ_IMAGE};
    use momo_base::fs::picture::{PIXEL_PNG, pixel_png};
    // The desktop's pool opens once in a process: this test has its own.
    const CHILD: &str = "MOMO_TEST_BOT_FILES";
    let dir = tempfile::tempdir().unwrap();
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "hub::desktop::bots::tests::reading_files_named_by_a_bot_still_requires_device_access",
            ])
            .env(CHILD, "1")
            .env("MOMO_TEST_MOMO_HOME", dir.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(
            child.status.success() && out.contains("1 passed"),
            "{out}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        return;
    }
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let profile = dir.path();
    let (events, tx, rx) = Events::capture();
    let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
    let _fixture = sessions::Fixture::new(profile, events.clone(), tx, rx, wire.id);
    let _tabs = crate::pool::peer::test_owner(events.clone(), profile.to_owned()).await;
    let files = Files {
        bots: Some(profile.join("bots.json")),
        bots_root: Some(profile.join("bots")),
        items: Some(profile.join("items.json")),
        ..Default::default()
    };
    let port = Port::open(&events, PORT, Default::default()).unwrap();
    let (caps, tuning) = Default::default();
    let host = AgentControl::new(port, caps, &files, tuning, system_clock()).unwrap();
    host.host.port().test_attach(|method, args| {
        let reply = notify(method, &args);
        Box::pin(async move { Ok(reply) })
    });
    service::test_register(PORT, host.clone());
    struct Unregister;
    impl Drop for Unregister {
        fn drop(&mut self) {
            if let Ok(c) = service::instance(PORT) {
                c.host.port().close();
            }
            service::test_unregister(PORT);
        }
    }
    let _cleanup = Unregister;
    let make = json!({"action":"create","name":"Rex"});
    host.bots_command(make).await.unwrap();
    let rex = host.bots().all()[0].clone();
    let reaches = |all: bool| {
        host.bots()
            .change(&rex.id, |bot| bot.all_paired = Some(all))
    };
    reaches(true);

    // A screenshot the bot took outside its folder, and one in it that a post names by its place there.
    let shots = profile.join("shots");
    let folder = Path::new(&rex.folder);
    fs::create_dir_all(&shots).unwrap();
    for at in [&shots, folder] {
        fs::write(at.join("shot.png"), pixel_png()).unwrap();
    }
    fs::write(folder.join("notes.md"), "kept").unwrap();
    let whole = shots.join("shot.png").to_string_lossy().into_owned();
    let paths = [&whole, &whole.replace('\\', "/"), "shot.png"];
    let tab = format!("~bots::{}", rex.id);
    let ask = |tab: &str, path: &str| json!({"rtab":tab,"path":path,"offset":0,"length":4});
    let picture = json!(format!("data:image/png;base64,{PIXEL_PNG}"));

    let page = crate::ipc::IpcContext {
        user_data: Some(profile.to_owned()),
        caller: serde_json::from_value(json!({"key":"w406","window":406})).unwrap(),
    };
    for path in paths {
        let request = json!({"tabId":tab,"path":path});
        let here = crate::ipc::test_call(&page, "fs:read-image", request).await;
        assert_eq!(here["dataUrl"], picture, "{path}: {here}");
        let there = wire.request(READ_IMAGE, ask(&tab, path)).await;
        assert_eq!(there["result"]["dataUrl"], picture, "{path}: {there}");
        for method in [
            FILE_PREVIEW,
            "fs.stat",
            "host.fs.readBinary",
            "host.fs.readRange",
        ] {
            let there = wire.request(method, ask(&tab, path)).await;
            assert_eq!(there["result"]["ok"], true, "{method} {path}: {there}");
        }
    }
    let text = wire.request("fs.read", ask(&tab, "notes.md")).await;
    assert_eq!(text["result"]["content"], "kept", "{text}");

    // What a tab of the bot's chat refuses is refused here: out of its folder, and another machine.
    for (path, code) in [
        ("../../shots/shot.png", "path_escapes_workspace"),
        ("//server/share/shot.png", "invalid_path"),
    ] {
        for method in [READ_IMAGE, FILE_PREVIEW] {
            let refused = wire.request(method, ask(&tab, path)).await;
            assert_eq!(
                refused["result"]["code"], code,
                "{method} {path}: {refused}"
            );
        }
    }
    let write = json!({"op":"write","path":"notes.md","content":"x","overwrite":true});
    for (method, params) in [
        ("fs.list", json!({"rtab":tab})),
        ("fs.search", json!({"rtab":tab,"request":{"query":"kept"}})),
        ("fs.mutate", json!({"rtab":tab,"mutation":write})),
        (
            "host.files.upload",
            json!({"rtab":tab,"name":"b.txt","dataBase64":"a2VwdA=="}),
        ),
        (
            "host.files.attachment",
            json!({"rtab":tab,"held":profile.join("missing-folder"),"copied":false,"file":false}),
        ),
        (
            "host.files.attachmentExport",
            json!({"rtab":tab,"request":{"id":"bot-folder","command":{"op":"release"}}}),
        ),
        ("tab.start", json!({"rtab":tab})),
    ] {
        let refused = wire.request(method, params).await;
        assert_eq!(
            refused["error"]["code"], "no_workspace",
            "{method}: {refused}"
        );
    }
    let listed = crate::ipc::test_call(&page, "fs:list", json!({"tabId":tab})).await;
    assert_eq!(listed["code"], "no_workspace", "{listed}");
    let change = json!({"tabId":tab,"mutation":write});
    let changed = crate::ipc::test_call(&page, "fs:mutate", change).await;
    assert_eq!(changed["code"], "no_workspace", "{changed}");
    assert_eq!(fs::read(folder.join("notes.md")).unwrap(), b"kept");

    // Only by the bot's own id, never through this computer to a third one, and only while it takes messages from
    // the computer that asks. A page here has no such limit.
    for other in ["~bots::Rex", "~bots::gone", "~bots::", "~bots"] {
        let refused = wire.request(READ_IMAGE, ask(other, &whole)).await;
        assert_eq!(refused["ok"], false, "{other}: {refused}");
    }
    let third = format!("~bots:third:{}", rex.id);
    let refused = wire.request(READ_IMAGE, ask(&third, &whole)).await;
    assert_eq!(refused["error"]["code"], "unknown_tab", "{refused}");

    // The bot's saved picture still needs the same grant after the original file is gone.
    let mut post = json!([{"version":"1.0","createSurface":{
        "surfaceId":"report","components":[{"id":"root","component":"Image","url":"shot.png"}]
    }}]);
    snapshot_images(&rex.folder, profile, &mut post).unwrap();
    fs::remove_file(folder.join("shot.png")).unwrap();
    let saved = post[0]["createSurface"]["components"][0]["url"]
        .as_str()
        .unwrap();
    reaches(false);
    for path in [whole.as_str(), saved] {
        let refused = wire.request(READ_IMAGE, ask(&tab, path)).await;
        assert_eq!(refused["error"]["code"], "no_workspace", "{refused}");
    }
    let peer = wire.peer.clone();
    host.bots().change(&rex.id, |bot| bot.reach = vec![peer]);
    for path in [whole.as_str(), saved] {
        let named = wire.request(READ_IMAGE, ask(&tab, path)).await;
        assert_eq!(named["result"]["dataUrl"], picture, "{named}");
    }
    host.bots().change(&rex.id, |bot| bot.reach.clear());
    let request = json!({"tabId":tab,"path":whole});
    let here = crate::ipc::test_call(&page, "fs:read-image", request).await;
    assert_eq!(here["dataUrl"], picture, "{here}");
    crate::pool::peer::test_close().await;
}

#[tokio::test]
async fn a_leader_here_asked_about_a_paired_bots_question_is_charged_once_and_within_the_limit() {
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let dir = tempfile::tempdir().unwrap();
    let (events, tx, rx) = Events::capture();
    let wire = Loopback::open(dir.path(), events.clone(), web::peer_request).await;
    let _fixture = sessions::Fixture::new(dir.path(), events, tx, rx, wire.id);
    let peer = wire.peer.clone();
    devices::instance(wire.id)
        .unwrap()
        .set_peer_limits(&json!({"deviceId":peer, "limits":{"requestsPerDay":1}}))
        .unwrap();
    let charge = |device: &str, question: u64| {
        charge_review(&json!({"device":device,"room":"r","item":"i","question":question}))
    };
    assert_eq!(charge(&peer, 1).unwrap(), json!({}));
    // Asked again after a relaunch: the same charge.
    assert_eq!(charge(&peer, 1).unwrap(), json!({}));
    let over = charge(&peer, 2).unwrap();
    assert!(over["refused"].as_str().unwrap().contains("request limit"));
    assert_eq!(charge("gone", 3).unwrap_err().code, "unknown_device");
}
