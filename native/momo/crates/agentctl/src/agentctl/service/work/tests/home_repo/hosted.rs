//! A hosted bot has one authenticated view. Its child has a local item
//! reservation, never a peer-supplied worker label.
use super::*;
use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
use crate::agentctl::service::home_repo::HomePeer;
use momo_services::home_repo::{AgentDenial, Error};
use std::sync::atomic::AtomicBool;

const CHAT_TAG: &str = "22222222222222222222222222222222";
const QUERY: &str = "CitrineRegression";
const SECRET: &str = "Private fixture text";

async fn denied(ctl: &AgentControl, tab: &str, ticket: &Value, code: &str) {
    for (name, args) in [
        ("momo_home_search", json!({"query":QUERY})),
        ("momo_home_search", json!({"insights":true})),
        ("momo_home_read", ticket.clone()),
        ("momo_home_links", ticket.clone()),
        (
            "momo_home_propose",
            json!({"kind":"decision","title":"One","problem":"Repeated work","resolution":"Reuse the verified result.","evidence":[CHECK]}),
        ),
    ] {
        let out = ctl.run(tab, name, args, None).await;
        assert!(
            out.is_error && out.text.contains(code) && !out.text.contains(SECRET),
            "{name}: {}",
            out.text
        );
    }
    let result = ctl
        .run(
            tab,
            "momo_recall",
            json!({"query":QUERY,"include_home":true}),
            None,
        )
        .await;
    assert!(
        !result.is_error && result.text.contains(code) && !result.text.contains(SECRET),
        "{}",
        result.text
    );
    let recall: Value = serde_json::from_str(&result.text).unwrap();
    assert!(
        recall["hits"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["source"] != "home")
    );
}

async fn allowed(ctl: &AgentControl, tab: &str) -> Value {
    let tool = async |name, args| {
        let out = ctl.run(tab, name, args, None).await;
        assert!(!out.is_error, "{name}: {}", out.text);
        serde_json::from_str::<Value>(&out.text).unwrap()
    };
    let hits = tool("momo_home_search", json!({"query":QUERY})).await;
    let ticket = json!({"ref":hits["hits"][0]["ref"]});
    assert!(tool("momo_home_search", json!({"insights":true})).await["insights"].is_object());
    assert!(
        tool("momo_home_read", ticket.clone()).await["text"]
            .as_str()
            .unwrap()
            .contains(SECRET)
    );
    assert_eq!(
        tool("momo_home_links", ticket.clone()).await["links"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let recall = tool("momo_recall", json!({"query":QUERY,"include_home":true})).await;
    assert_eq!(recall["hits"][0]["source"], "home", "{recall}");
    let proposal = json!({"kind":"decision","title":format!("Cache {tab}"),
        "problem":"Repeated work","resolution":"Reuse the verified result.","evidence":[CHECK]});
    assert!(tool("momo_home_propose", proposal).await["receipt"].is_string());
    ticket
}

#[tokio::test]
async fn home_tools_require_the_live_peer_bot_and_its_own_active_worker() {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let fixture = Fixture::new().await;
    fixture
        .save("lessons/second.md", "# Second\nRelated page.\n")
        .await;
    fixture
        .save(
            "lessons/first.md",
            &format!("# First\n{QUERY} {SECRET}. See [[lessons/second]].\n"),
        )
        .await;
    fixture.manage(json!({"op":"sync"})).await.unwrap();
    let readonly = Arc::new(AtomicBool::new(false));
    let mode = readonly.clone();
    let (ctl, _, id) = ada(&root, Mails::default(), move |op, args| {
        (op == "command" && args["command"]["type"] == "get_settings").then(|| {
            let mode = if mode.load(Ordering::Acquire) {
                "read-only"
            } else {
                "always-ask"
            };
            json!({"success":true,"data":{"values":{"tools.approvalMode":mode}}})
        })
    })
    .await;
    let bot = ctl.bot_named("Ada").unwrap();
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let handle = ResumeHandle::new(backend, "bot-thread");
    ctl.bots()
        .change(&id, |b| {
            b.home = Some(handle.native_id.clone());
            b.home_handle = Some(handle.clone());
            b.sessions.push(handle.native_id.clone());
            b.all_paired = Some(true);
        })
        .unwrap();
    let worker = root.0.join("work");
    for (dir, tag, run) in [
        (Path::new(&bot.folder), CHAT_TAG, "chat"),
        (worker.as_path(), TAG, "worker"),
    ] {
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname='test_host'\nversion='0.1.0'\n",
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "#[test] fn verify() {}").unwrap();
        assert!(
            Command::new("cargo")
                .args(["generate-lockfile", "--offline"])
                .current_dir(dir)
                .status()
                .unwrap()
                .success()
        );
        check_for(dir, run, true, tag);
    }
    let mut world = bot_world(&bot.folder);
    for (slot, name, path, tag, folder) in [
        (1, "bot1", "bot-thread", CHAT_TAG, Path::new(&bot.folder)),
        (3, "work1", "worker-thread", TAG, worker.as_path()),
        (
            2,
            "send1",
            "other-thread",
            "other-tag",
            Path::new(&bot.folder),
        ),
        (
            0,
            "main0001",
            "ordinary-thread",
            "ordinary-tag",
            root.0.as_path(),
        ),
    ] {
        world["windowOf"][name] = json!(i64::MIN.to_string());
        world["tabs"][slot] = tab(
            name,
            json!({"cwd":folder,"sessionPath":path,"laneTab":name,
            "processTag":tag,"sessionGeneration":1,"backend":backend,"nativeHandle":ResumeHandle::new(backend,path)}),
        );
    }
    world["tabs"][2]["botChatId"] = json!(id);
    world["tabs"][3]["agentWorker"] = json!(true);
    world["tabs"][3]["openedBySession"] = json!("bot-thread");
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    let publish = |seq, state: &Value| {
        crate::ports::apply_state(ctl.host.port(), seq, &state.to_string()).unwrap()
    };
    publish(1, &world);
    ctl.set_home_window_check(|win, _| {
        if win == i64::MIN {
            Err(AgentDenial::PeerWindow.into())
        } else {
            Err(Error::Forbidden)
        }
    });
    let live = Arc::new(AtomicBool::new(true));
    let connect = |link, native_home: Option<String>| {
        ctl.set_home_peers(
            [
                ("bot1", "bot-thread"),
                ("send1", "other-thread"),
                ("main0001", "ordinary-thread"),
            ]
            .into_iter()
            .map(|(tab, session)| {
                let live = live.clone();
                (
                    tab.into(),
                    HomePeer {
                        device: "peer".into(),
                        link,
                        lane: tab.into(),
                        session: session.into(),
                        stock_id: None,
                        native_home: native_home.clone(),
                        live: Arc::new(move || live.load(Ordering::Acquire)),
                    },
                )
            })
            .collect(),
        );
    };
    connect(1, Some(id.clone()));
    ctl.connect_home_repo(fixture.home.clone(), None).unwrap();
    let out = ctl
        .run(
            "bot1",
            "momo_item",
            json!({"action":"add","title":"Cache repair"}),
            None,
        )
        .await;
    assert!(!out.is_error, "{}", out.text);
    let item = ctl.items().visible(ctl.now()).next().unwrap().clone();
    let work = serde_json::from_value(json!({"generation":1,"requestedBy":"bot-thread",
        "effectKey":"open-1","acceptedTab":"work1","session":"worker-thread","processTag":TAG}))
    .unwrap();
    ctl.items().commit_work(&item.id, work).unwrap();
    let chat = allowed(&ctl, "bot1").await;
    let ticket = allowed(&ctl, "work1").await;
    assert!(
        ctl.run("work1", "momo_home_read", chat.clone(), None)
            .await
            .is_error
    );
    denied(&ctl, "main0001", &chat, "peer_window").await;
    denied(&ctl, "send1", &chat, "peer_window").await;
    readonly.store(true, Ordering::Release);
    let out = ctl.run("bot1","momo_home_propose",json!({"kind":"decision","title":"Refused","problem":"Repeated work","resolution":"Do not save this.","evidence":[CHECK]}),None).await;
    assert!(out.is_error && out.text.contains("writable turn"));
    readonly.store(false, Ordering::Release);
    ctl.scope_turn(
        "bot-thread",
        crate::agentctl::service::turn_scope::ScopedTurn {
            scope: crate::agent::TurnPermissionScope::MemoryUpkeep,
            bot: id.clone(),
            run: "restricted".into(),
            token: "0123456789abcdef".into(),
        },
    );
    assert!(
        ctl.run("bot1", "momo_home_read", chat.clone(), None)
            .await
            .is_error
    );
    denied(&ctl, "work1", &ticket, "forbidden").await;
    assert!(ctl.unscope_turn("bot-thread", "restricted"));
    ctl.items()
        .change(&item.id, |row| row.work.as_mut().unwrap().generation += 1)
        .unwrap();
    assert!(
        ctl.run("work1", "momo_home_read", ticket.clone(), None)
            .await
            .is_error
    );
    ctl.items()
        .change(&item.id, |row| row.work.as_mut().unwrap().generation = 1)
        .unwrap();
    // A folder observation can populate home, then a CLI promotion can
    // populate home_handle. Neither changes how this view was opened.
    connect(1, None);
    ctl.bots().change(&id, |b| b.home_handle = None).unwrap();
    denied(&ctl, "bot1", &chat, "forbidden").await;
    ctl.bots()
        .change(&id, |b| b.home_handle = Some(handle))
        .unwrap();
    denied(&ctl, "bot1", &chat, "forbidden").await;
    denied(&ctl, "work1", &ticket, "forbidden").await;
    connect(1, Some(id.clone()));
    live.store(false, Ordering::Release);
    denied(&ctl, "bot1", &chat, "forbidden").await;
    denied(&ctl, "work1", &ticket, "forbidden").await;
    live.store(true, Ordering::Release);
    connect(2, Some(id.clone()));
    assert!(
        ctl.run("bot1", "momo_home_read", chat.clone(), None)
            .await
            .is_error
    );
    ctl.bots().change(&id, |b| b.paused = true).unwrap();
    denied(&ctl, "bot1", &chat, "forbidden").await;
    denied(&ctl, "work1", &ticket, "forbidden").await;
    ctl.bots().change(&id, |b| b.paused = false).unwrap();
    world["tabs"][1]["hidden"] = json!(true);
    publish(2, &world);
    denied(&ctl, "bot1", &chat, "forbidden").await;
    denied(&ctl, "work1", &ticket, "forbidden").await;
    world["tabs"][1]["hidden"] = json!(false);
    world["tabs"][3]["hidden"] = json!(true);
    publish(3, &world);
    denied(&ctl, "work1", &ticket, "forbidden").await;
    world["tabs"][3]["hidden"] = json!(false);
    publish(4, &world);
    ctl.items()
        .change(&item.id, |row| {
            row.work.as_mut().unwrap().requested_by = "other-thread".into()
        })
        .unwrap();
    denied(&ctl, "work1", &ticket, "forbidden").await;
    ctl.items()
        .change(&item.id, |row| {
            row.work.as_mut().unwrap().requested_by = "bot-thread".into();
            row.status = "done".into();
        })
        .unwrap();
    denied(&ctl, "work1", &ticket, "forbidden").await;

    let mut other = ctl.items().get(&item.id).unwrap().clone();
    ctl.items()
        .change(&item.id, |row| row.work.as_mut().unwrap().released = true)
        .unwrap();
    other.id = "other-item".into();
    other.number = 0;
    other.bot = "another-board".into();
    other.events.clear();
    other.status = item.status;
    ctl.bots().add(crate::agentctl::journal::bots::BotRecord {
        id: other.bot.clone(),
        name: "Other".into(),
        folder: root.0.join("other").to_string_lossy().into_owned(),
        ..Default::default()
    });
    ctl.items().add(other).unwrap();
    assert_eq!(
        ctl.items().bound_worker(Some("work1"), None),
        Some(("other-item", 1))
    );
    denied(&ctl, "work1", &ticket, "forbidden").await;
    // Stock authority also requires the host-minted pin, even when the
    // folder and the registered Home path both match.
    let stock = root.0.join("home.jsonl").to_string_lossy().into_owned();
    ctl.bots()
        .change(&id, |bot| {
            bot.home = Some(stock.clone());
            bot.home_handle = None;
            bot.chat_pins.push(crate::agentctl::journal::bots::ChatPin {
                path: stock.clone(),
                id: "saved".into(),
            });
        })
        .unwrap();
    world["tabs"][1]["sessionPath"] = json!(stock);
    world["tabs"][1]["backend"] = json!(BackendId::Omp);
    world["tabs"][1]["nativeHandle"] = Value::Null;
    publish(5, &world);
    for (stock_id, allowed) in [("different", false), ("saved", true)] {
        ctl.set_home_peers(
            [(
                "bot1".into(),
                HomePeer {
                    device: "peer".into(),
                    link: 2,
                    lane: "bot1".into(),
                    session: stock.clone(),
                    stock_id: Some(stock_id.into()),
                    native_home: None,
                    live: Arc::new(|| true),
                },
            )]
            .into(),
        );
        let out = ctl
            .run("bot1", "momo_home_search", json!({"query":QUERY}), None)
            .await;
        assert_eq!(!out.is_error, allowed, "{}", out.text);
        assert_eq!(out.text.contains(SECRET), allowed);
    }
    ctl.host.port().close();
}
