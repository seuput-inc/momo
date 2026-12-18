use super::*;
use crate::agentctl::{
    journal::system_clock,
    service::{
        self, AgentControl, Files,
        desktop::PORT,
        host::{Caps, Services as Host},
    },
};
use crate::pool::peer;
use devices::routes::Loopback;

struct Control;
impl Drop for Control {
    fn drop(&mut self) {
        if let Ok(c) = service::instance(PORT) {
            c.host.port().close();
        }
        service::test_unregister(PORT);
    }
}

async fn answer(wire: &mut Loopback, tab: &str, session: &str, allowed: bool) {
    let event = wire.challenge().await;
    assert_eq!(event["tab"], tab);
    assert_eq!(event["check"]["session"], session);
    assert_eq!(event["check"]["generation"], 2);
    let reply = wire
        .request(
            "host.item.verdict",
            json!({"request":event["request"],"allowed":allowed,"mailKey":null}),
        )
        .await;
    assert_eq!(reply["ok"], true, "{reply}");
}

pub(in crate::hub::desktop) async fn check(wire: &mut Loopback, profile: &Path, events: Events) {
    let _seen = peer::test_owner(events.clone(), profile.to_path_buf()).await;
    let state = serde_json::from_value(json!({"enabled":true})).unwrap();
    let port = crate::ports::Port::open(&events, PORT, state).unwrap();
    let files = Files {
        items: Some(profile.join("items.json")),
        momo_home: Some(profile.into()),
        ..Default::default()
    };
    let ctl = AgentControl::new(
        port,
        Caps {
            services: Host::Desktop,
            ..Default::default()
        },
        &files,
        Default::default(),
        system_clock(),
    )
    .unwrap();
    ctl.host.port().test_attach(crate::pool::test_invoke);
    service::test_register(PORT, ctl.clone());
    let _control = Control;
    let ready = wire.request("host.item.fence", json!({})).await;
    assert_eq!(ready["result"], 1, "{ready}");
    let backend = json!({"workerRoute":null});
    let probe = wire.request("host.item.backend", backend.clone()).await;
    assert_eq!(probe["ok"], true, "{probe}");
    assert!(probe["result"].is_null(), "{probe}");

    for (name, blocked) in [("other", false), ("owner", true)] {
        wire.item_policy(name, blocked);
        for method in devices::routes::DESKTOP_METHODS
            .iter()
            .filter(|m| m.starts_with("host.item."))
        {
            let refused = wire.request(method, json!({})).await;
            assert_eq!(
                refused["error"]["code"], "remote_blocked",
                "{method}: {refused}"
            );
        }
    }
    wire.item_policy("owner", false);
    wire.replace_key("different");
    let refused = wire.request("host.item.fence", json!({})).await;
    assert_eq!(refused["error"]["code"], "remote_blocked", "{refused}");
    wire.replace_key("key");

    let registry = crate::accounts::registry_for_dir(profile);
    let runtime = crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic);
    let account = registry.add_api(crate::accounts::AddApiRequest {
        backend: runtime,
        label: "fixture".into(),
        api_key: "sample".into(),
        custom_base_url: None,
    });
    assert!(account.ok);
    let probe = wire.request("host.item.backend", backend).await;
    assert_eq!(probe["result"], json!(runtime), "{probe}");
    let accept = |key: char, generation: u64| json!({"backend":runtime,"workerRoute":null,"effect":{"item":"job","generation":generation,"effectKey":key.to_string().repeat(32)}});
    let old = format!("item-{}", "a".repeat(32));
    let tab = format!("item-{}", "b".repeat(32));
    let mut moved = accept('a', 1);
    moved["backend"] = json!(crate::agent::BackendId::Omp);
    moved["workerRoute"] = Value::Null;
    let changed = wire.request("host.item.accept", moved).await;
    assert_eq!(changed["result"]["backendChanged"], true, "{changed}");
    assert!(!profile.join("paired-item-opens.json").exists());

    let first = wire.request("host.item.accept", accept('a', 1)).await;
    assert_eq!(first["result"], true, "{first}");
    let tree = wire
        .request(
            "host.item.worktree",
            json!({"itemTab":old,"name":"worker","baseCwd":profile,"branchPrefix":"momo/agent/"}),
        )
        .await;
    assert_eq!(tree["ok"], false, "{tree}");
    let rollback = wire
        .request("host.item.worktree", json!({"itemTab":old,"discard":true}))
        .await;
    assert_eq!(rollback["result"], true, "{rollback}");
    for _ in 0..2 {
        let accepted = wire.request("host.item.accept", accept('b', 2)).await;
        assert_eq!(accepted["result"], true, "{accepted}");
    }
    let retired = wire.request("host.item.accept", accept('a', 1)).await;
    assert!(
        retired["error"]["message"]
            .as_str()
            .unwrap()
            .contains("retired"),
        "{retired}"
    );
    let repo = profile.join("repo");
    let worktree = profile.join("worker");
    crate::git::repo_at(&repo);
    let request =
        json!({"itemTab":tab,"name":"worker","baseCwd":repo,"branchPrefix":"momo/agent/"});
    // Substitute only the checkout location. The production creator uses the
    // person's workspaces root and a running desktop session index.
    let svc = active().unwrap();
    svc.item_tree(&wire.peer, wire.link, &request, async |input: &Value| {
        assert_eq!(input["name"], "worker");
        let branch = "momo/agent/worker";
        crate::git::sh(
            &repo,
            &["worktree", "add", "-b", branch, worktree.to_str().unwrap()],
        );
        Ok(json!({"path":worktree,"baseCwd":repo,"branch":branch}))
    })
    .await
    .unwrap();
    let replay = wire.request("host.item.worktree", request.clone()).await;
    assert_eq!(replay["result"]["path"], json!(worktree), "{replay}");
    let mut changed = request;
    changed["name"] = json!("different");
    assert_eq!(
        wire.request("host.item.worktree", changed).await["ok"],
        false
    );
    let open = json!({"rtab":tab,"fresh":true,"cwd":worktree,"backend":runtime});
    let mut substituted = open.clone();
    substituted["backend"] = json!(crate::agent::BackendId::Omp);
    let rejected = wire.request("host.item.open", substituted).await;
    assert_eq!(rejected["error"]["code"], "remote_blocked", "{rejected}");
    let ordinary = wire.request("tab.open", open.clone()).await;
    assert_eq!(ordinary["error"]["code"], "remote_blocked", "{ordinary}");
    let started = wire.request("host.item.open", open.clone()).await;
    assert_eq!(started["ok"], true, "{started}");
    let session = profile.join("worker.jsonl").to_string_lossy().into_owned();
    let (hosted, mut seen) =
        peer::test_item_lane(wire.peer.clone(), tab.clone(), session.clone()).await;
    let activated = wire.request("host.item.start", json!({"rtab":tab})).await;
    assert_eq!(activated["ok"], true, "{activated}");
    let active_rollback = wire
        .request("host.item.worktree", json!({"itemTab":tab,"discard":true}))
        .await;
    assert_eq!(
        active_rollback["error"]["code"], "remote_blocked",
        "{active_rollback}"
    );
    assert!(worktree.is_dir());
    let mark = json!({"rtab":tab,"reportOpener":"paired-holder","command":{"type":"agent_control_worker","managed":true,"itemTab":tab,"from":"owner"}});
    let expired = wire.send_request("host.item.command", mark.clone()).await;
    let event = wire.challenge().await;
    let refused = wire.response(expired).await;
    assert_eq!(refused["error"]["code"], "remote_blocked", "{refused}");
    let late = wire
        .request(
            "host.item.verdict",
            json!({"request":event["request"],"allowed":true,"mailKey":null}),
        )
        .await;
    assert_eq!(late["error"]["code"], "remote_blocked", "{late}");
    assert!(seen.try_recv().is_err());
    for allowed in [false, true] {
        let id = wire.send_request("host.item.command", mark.clone()).await;
        answer(wire, &tab, &session, allowed).await;
        let reply = wire.response(id).await;
        if allowed {
            assert_eq!(reply["result"]["data"]["itemFence"], 1, "{reply}");
            assert_eq!(seen.try_recv().unwrap()["type"], "agent_control_worker");
        } else {
            assert_eq!(reply["error"]["code"], "remote_blocked", "{reply}");
            assert!(seen.try_recv().is_err());
        }
    }
    let stolen = wire
        .request("tab.open", json!({"rtab":"another","sessionPath":session}))
        .await;
    assert_eq!(stolen["error"]["code"], "remote_blocked", "{stolen}");
    // A tool call enters through the lane's checkPeerItem callback. Its
    // process and saved session must resolve back to this exact worker.
    let peer = wire.peer.clone();
    let tool = async {
        let check = service::paired_item::Check {
            item: "job".into(),
            generation: 2,
            session: session.clone(),
            mail: None,
        };
        assert!(
            service::paired_item::permitted(
                files.items.as_deref().unwrap(),
                &peer,
                &tab,
                std::process::id(),
                &check,
            )
            .await
        );
    };
    tokio::join!(tool, answer(wire, &tab, &session, true));
    let redirected = wire
        .request(
            "host.item.restart",
            json!({"rtab":tab,"sessionPath":"another"}),
        )
        .await;
    assert_eq!(
        redirected["error"]["code"], "remote_blocked",
        "{redirected}"
    );
    for _ in 0..2 {
        let cmd = json!({"rtab":tab,"command":{"type":"prompt","itemFirst":tab,"message":"first"}});
        let id = wire.send_request("host.item.command", cmd).await;
        answer(wire, &tab, &session, true).await;
        let reply = wire.response(id).await;
        assert_eq!(reply["result"]["success"], true, "{reply}");
    }
    assert_eq!(seen.try_recv().unwrap()["message"], "first");
    assert!(seen.try_recv().is_err());

    let args = json!({"kind":"done","text":"done","dispatch":"d1"});
    crate::pool::test_invoke("state", json!({})).await.unwrap();
    let report = async {
        let result = ctl.run(&hosted, "momo_report", args.clone(), None).await;
        assert!(!result.is_error, "{}", result.text);
    };
    let receiver = async {
        let msg = wire.tab_event(&tab, "workerReport").await;
        assert_eq!(msg["args"], args);
        assert_eq!(msg["opener"], "paired-holder");
        let result = json!({"type":"workerReportResult","id":msg["id"],"result":{"isError":false,"text":"received"}});
        let ack = wire
            .request("tab.sideChannel", json!({"rtab":tab,"frame":result}))
            .await;
        assert_eq!(ack["ok"], true, "{ack}");
    };
    tokio::join!(report, receiver);
    crate::sessions::deleted::add_of(&session, None, None);
    let deleted = wire.request("host.item.start", json!({"rtab":tab})).await;
    crate::sessions::deleted::clear(&session);
    assert_eq!(deleted["ok"], false, "{deleted}");
    let closed = wire.request("tab.close", json!({"rtab":tab})).await;
    crate::sidecar::unregister_test_lane(&hosted);
    assert_eq!(closed["ok"], true, "{closed}");
    let repeat = wire.request("host.item.open", open).await;
    assert_eq!(repeat["ok"], false, "{repeat}");
    let late_rollback = wire
        .request("host.item.worktree", json!({"itemTab":tab,"discard":true}))
        .await;
    assert_eq!(late_rollback["ok"], false, "{late_rollback}");
    assert!(worktree.is_dir());
    peer::test_close().await;
}

#[tokio::test]
async fn verdict_requires_the_same_link_and_mail_and_disconnect_drops_the_waiter() {
    let pending = Challenges::default();
    for disconnected in [false, true] {
        let (answer, rx) = oneshot::channel();
        pending.waiting.relock().insert(
            "request".into(),
            Challenge {
                link: 7,
                mail: Some("key".into()),
                answer,
            },
        );
        let verdict = json!({"request":"request","allowed":true,"mailKey":"wrong"});
        assert!(pending.verdict(8, &verdict).is_err());
        if disconnected {
            pending.disconnected(7);
            assert!(rx.await.is_err());
        } else {
            pending.verdict(7, &verdict).unwrap();
            assert!(!rx.await.unwrap());
        }
        assert!(pending.waiting.relock().is_empty());
    }
}
