use super::*;
use crate::agentctl::{journal::system_clock, service::Files};
use crate::ports::Port;
use crate::remote::devices::{self, routes::Loopback};
use std::cell::Cell;
use std::fs;

#[test]
fn charge_uses_the_journals_item_key_and_never_the_current_connection_for_a_retry() {
    let item = |key: &str| json!({"action":"item","id":"i","answer":{"choice":1},"requestId":key});
    let key = "🐈".repeat(200);
    let a = reservation(&item(&format!("\u{2003}{key}extra")), "old:1").unwrap();
    assert_eq!(a, reservation(&item(&key), "new:1").unwrap());
    assert!(a.1);
    assert_eq!(
        reservation(&item("\u{2003} "), "old:2"),
        Some(("old:2".to_owned(), false))
    );
    assert_eq!(
        reservation(&json!({"action":"create","kickoff":"\u{2003}"}), "ignored"),
        None
    );
    let room = json!({"action":"roomAsk","id":"r","mailId":"m"});
    let first = reservation(&room, "first").unwrap();
    assert_eq!(Some(first.clone()), reservation(&room, "retry"));
    assert!(!first.1);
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
