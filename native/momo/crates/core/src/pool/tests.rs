//! The pool through the hub, with a scripted main: a client that answers the core's questions as main's collaborators
//! would (a fake sidecar factory, windows that are never destroyed) and keeps everything the core pushed, in order.
//! The pool's parity suite (`src/main/sidecar-pool.test.ts`) runs the same rules through the real client.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

static NEXT_INSTANCE: AtomicU64 = AtomicU64::new(7000);

tokio::task_local! {
    /// A real page call must target its own scripted main while other tests open pools.
    pub(super) static IPC_POOL: u64;
}

thread_local! {
    /// The tabs main started (each test runs on a thread of its own).
    static STARTED: RefCell<HashSet<String>> = RefCell::default();
}

type Answer = Box<dyn FnMut(&str, &Value) -> Value>;

struct Main {
    write: WriteHalf<DuplexStream>,
    lines: BufReader<ReadHalf<DuplexStream>>,
    instance: u64,
    next: u64,
    /// Every item the core pushed, in order.
    items: Vec<Value>,
    /// Every question the core asked, in order, with its payload.
    asked: Vec<(String, Value)>,
    answer: Answer,
}

fn default_answer(q: &str, item: &Value) -> Value {
    match q {
        "blocked" => json!(false),
        "spawn" => json!({"status": "starting"}),
        "facts" => {
            let mut facts = serde_json::Map::new();
            for tab in item["tabs"].as_array().into_iter().flatten() {
                let started =
                    STARTED.with(|started| started.borrow().contains(tab.as_str().unwrap()));
                facts.insert(
                    tab.as_str().unwrap().to_string(),
                    json!({"cwd": "/work", "status": if started { "ready" } else { "asleep" }, "processAlive": false, "shared": false,
                           "sleep": true, "rpc": true, "bridge": true}),
                );
            }
            Value::Object(facts)
        }
        "window" => json!({"destroyed": false, "web": false}),
        "switchBackend" => json!(true),
        "start" => {
            STARTED.with(|started| {
                started
                    .borrow_mut()
                    .insert(item["tab"].as_str().unwrap().to_string())
            });
            Value::Null
        }
        _ => Value::Null,
    }
}

impl Main {
    async fn start(opts: Value) -> Main {
        let (client, server_io) = tokio::io::duplex(1 << 20);
        let (server_read, server_write) = tokio::io::split(server_io);
        tokio::spawn(crate::hub::serve_conn(server_read, server_write, None));
        let (read, write) = tokio::io::split(client);
        let instance = NEXT_INSTANCE.fetch_add(1, Ordering::SeqCst);
        let mut main = Main {
            write,
            lines: BufReader::new(read),
            instance,
            next: 0,
            items: Vec::new(),
            asked: Vec::new(),
            answer: Box::new(default_answer),
        };
        main.request(
            "hub.open",
            json!({"id": instance, "kind": "pool", "opts": opts}),
        )
        .await;
        main
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let frame = self.exchange(method, params).await;
        assert_eq!(frame["ok"], true, "{method} failed: {frame}");
        frame["result"].clone()
    }

    /// The whole reply frame of a request, a refusal included.
    async fn exchange(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let line = json!({"id": id, "method": method, "params": params}).to_string() + "\n";
        self.write.write_all(line.as_bytes()).await.unwrap();
        self.reply_to(id, |_| false).await.unwrap()
    }

    /// Reads frames until the reply to request `id`, answering the core's questions and keeping its items, except
    /// the first question `hold` picks: that one is returned unanswered (`Err`) for the test to answer later.
    async fn reply_to(
        &mut self,
        id: u64,
        mut hold: impl FnMut(&Value) -> bool,
    ) -> Result<Value, Value> {
        loop {
            let mut line = String::new();
            assert!(
                self.lines.read_line(&mut line).await.unwrap() > 0,
                "the core ended"
            );
            let frame: Value = serde_json::from_str(&line).unwrap();
            if frame["id"] == id {
                return Ok(frame);
            }
            if frame["event"] != "hub.out" {
                continue;
            }
            let items = frame["data"]["items"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let mut held = None;
            for item in items {
                if item["k"] != "ask" {
                    self.items.push(item);
                } else if held.is_none() && hold(&item) {
                    held = Some(item);
                } else {
                    let q = item["q"].as_str().unwrap().to_string();
                    self.asked.push((q.clone(), item.clone()));
                    let value = (self.answer)(&q, &item);
                    self.reply_ask(&item, value).await;
                }
            }
            if let Some(item) = held {
                return Err(item);
            }
        }
    }

    async fn reply_ask(&mut self, item: &Value, value: Value) {
        self.next += 1;
        let reply = json!({"id": self.next, "method": "hub.answer",
                           "params": {"ask": item["ask"], "value": value}})
        .to_string()
            + "\n";
        self.write.write_all(reply.as_bytes()).await.unwrap();
    }

    async fn call(&mut self, method: &str, mut params: Value) -> Value {
        params["now"] = json!(1_000);
        let to = self.instance;
        self.request(
            "hub.call",
            json!({"to": to, "method": method, "params": params}),
        )
        .await
    }

    /// A call that may be refused: the reply frame as it came.
    async fn try_call(&mut self, method: &str, mut params: Value) -> Value {
        params["now"] = json!(1_000);
        let to = self.instance;
        self.exchange(
            "hub.call",
            json!({"to": to, "method": method, "params": params}),
        )
        .await
    }

    /// A pool entry point main calls (`ipc_*`), served while it waits on the core.
    async fn serve<T: Send + 'static>(
        &mut self,
        future: impl Future<Output = Result<T, crate::server::Fault>> + Send + 'static,
    ) -> T {
        let task = tokio::spawn(future);
        while !task.is_finished() {
            self.request("hub.sync", json!({})).await;
            tokio::task::yield_now().await;
        }
        // The last sync above can precede the job that finished the IPC call. Drain that
        // job's pushes too before a test inspects the receiving window's frames.
        self.request("hub.sync", json!({})).await;
        task.await.unwrap().unwrap()
    }

    async fn release_if_idle(&mut self, tab: &str) -> bool {
        let close = super::ipc_close_tab(
            Some(self.instance),
            1,
            tab.into(),
            None,
            None,
            true,
            super::Only::Any,
        );
        self.serve(close).await == super::TabClose::Released
    }

    async fn release_turn(&mut self, tab: &str, expected: &Value) -> bool {
        let close = super::ipc_close_tab(
            Some(self.instance),
            1,
            tab.into(),
            Some(expected.clone()),
            None,
            false,
            super::Only::Any,
        );
        self.serve(close).await == super::TabClose::Released
    }

    async fn can_release(&mut self, tab: &str, expected: &Value) -> bool {
        let instance = self.instance;
        let tab = tab.to_owned();
        let expected = super::AutoCloseTurn::parse(expected);
        super::on_pool(Some(instance), move |ctx| {
            Box::pin(async move {
                ctx.is_some_and(|ctx| {
                    ctx.with(|p| {
                        p.entry(&tab)
                            .zip(expected.as_ref())
                            .is_some_and(|(e, t)| p.can_release(e, t))
                    })
                })
            })
        })
        .await
        .unwrap()
    }

    /// The tab's `closeTurn` as its window lists it.
    async fn close_turn(&mut self, win: i64, tab: &str) -> Value {
        let tabs = self.call("tabsForWindow", json!({"win": win})).await;
        let turn = tabs
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tabId"] == tab)
            .map(|entry| entry["closeTurn"].clone())
            .unwrap_or(Value::Null);
        assert!(turn.is_object(), "no close turn for {tab}: {tabs}");
        turn
    }

    async fn tab_fact(&mut self, win: i64, tab: &str, key: &str) -> Value {
        let tabs = self.call("tabsForWindow", json!({"win": win})).await;
        tabs.as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["tabId"] == tab)
            .map(|entry| entry[key].clone())
            .unwrap_or(Value::Null)
    }

    async fn feed(&mut self, tab: &str, event: &str, payload: Value) {
        self.call(
            "feed",
            json!({"tab": tab, "event": event, "payload": payload}),
        )
        .await;
    }

    /// A batch of the sidecar's events as main feeds it (`pageEvents`: the core projects it, then its rules read it).
    async fn feed_events(&mut self, tab: &str, events: Value) {
        self.feed(tab, "pageEvents", json!({"events": events}))
            .await;
    }

    /// The sidecar's status, stamped with the host's turn when it names one (main leaves `hostTurn` out otherwise).
    async fn feed_status(&mut self, tab: &str, status: &str, host_turn: Value) {
        let mut payload = json!({"status": status, "failure": null});
        if !host_turn.is_null() {
            payload["hostTurn"] = host_turn;
        }
        self.feed(tab, "status", payload).await;
    }

    /// A blocking question the sidecar raised (`FakeSidecar.emitExtensionUi`).
    async fn feed_question(&mut self, tab: &str, id: &str) {
        let request = json!({"type": "extension_ui_request", "id": id, "method": "confirm", "title": "Proceed?",
                             "message": "ok?"});
        self.feed(
            tab,
            "extensionUi",
            json!({"request": request, "kinds": ask_kinds(true)}),
        )
        .await;
    }

    fn disposed(&self, tab: &str) -> usize {
        self.asked
            .iter()
            .filter(|(q, item)| q == "dispose" && item["tab"] == tab)
            .count()
    }

    async fn acquire(&mut self, tab: &str, win: i64, session: Option<&str>, defer: bool) -> Value {
        self.call(
            "acquire",
            json!({"cwd": "/work", "win": win, "tab": tab, "sessionPath": session, "kind": "agent",
                   "deferStart": defer}),
        )
        .await
    }

    /// Leave one callback of an acquire unanswered so another request can interleave with it.
    async fn hold_acquire(&mut self, tab: &str, question: &str) -> (u64, Value) {
        self.next += 1;
        let id = self.next;
        let line = json!({"id": id, "method": "hub.call", "params": {
            "to": self.instance, "method": "acquire",
            "params": {"tab": tab, "win": 1, "cwd": "/work", "sessionPath": "/s/original", "now": 1_000}
        }}).to_string() + "\n";
        self.write.write_all(line.as_bytes()).await.unwrap();
        let item = self
            .reply_to(id, |item| item["q"] == question)
            .await
            .expect_err("acquire reached its callback");
        (id, item)
    }

    async fn owner(&mut self, path: &str, device: Option<&str>) -> Value {
        self.call("sessionOwner", json!({"path": path, "device": device}))
            .await
    }

    async fn foreign_owner(&mut self, tab: Option<&str>, path: &str) -> Value {
        self.call("foreignSessionOwner", json!({"tab": tab, "path": path}))
            .await
    }

    async fn owner_is_live(&mut self, path: &str) -> bool {
        self.call("sessionOwnerIsLive", json!({"path": path}))
            .await
            .as_bool()
            .unwrap()
    }

    async fn note_session_file(&mut self, tab: &str, file: Option<&str>) {
        self.call("noteSessionFile", json!({"tab": tab, "file": file}))
            .await;
    }

    /// The `send` items on `channel` so far, as `(windows, data)`.
    fn sends(&self, channel: &str) -> Vec<(Vec<i64>, Value)> {
        self.items
            .iter()
            .filter(|item| item["k"] == "send" && item["channel"] == channel)
            .map(|item| {
                let wins = item["wins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(Value::as_i64)
                    .collect();
                (wins, item["data"].clone())
            })
            .collect()
    }

    fn asks(&self, q: &str) -> usize {
        self.asked.iter().filter(|(asked, _)| asked == q).count()
    }
}

fn ask_kinds(blocking: bool) -> Value {
    json!({"blocking": blocking, "signIn": false, "approval": false, "label": "Proceed?"})
}

fn opts() -> Value {
    json!({"layoutVersion": 1, "maxFormerTabIds": 8, "stopSessionWaitMs": 60_000, "testTabIds": true})
}

#[tokio::test]
async fn a_local_acquire_cannot_take_back_a_closed_reservation() {
    for question in ["spawn", "acquired", "start"] {
        let mut main = Main::start(opts()).await;
        let (request, held) = main.hold_acquire("same-id", question).await;
        if question == "spawn" {
            assert!(held["entry"].is_u64());
            assert!(
                main.call("tabLayoutForWindow", json!({"win":1}))
                    .await
                    .is_null()
            );
            assert_eq!(
                main.call("tabsForWindow", json!({"win":1})).await,
                json!([])
            );
            assert_eq!(
                main.acquire("same-id", 2, None, false).await,
                json!({"ok":false, "added":true})
            );
            main.call("ensureStarted", json!({"tab":"same-id"})).await;
            assert_eq!(main.asks("start"), 0);
        }
        main.call("windowClosed", json!({"win":1})).await;
        assert_eq!(main.disposed("same-id"), 1, "{question}");
        assert_eq!(
            main.acquire("same-id", 2, Some("/s/new"), true).await["ok"],
            true
        );

        main.reply_ask(&held, Value::Null).await;
        let frame = main.reply_to(request, |_| false).await.unwrap();
        assert_eq!(
            frame["result"],
            json!({"ok":false, "added":true}),
            "{question}"
        );
        assert!(main.owner("/s/original", None).await.is_null());
        assert_eq!(main.owner("/s/new", None).await["winId"], 2);
        assert_eq!(main.disposed("same-id"), 1);
        assert_eq!(
            main.asks("start"),
            0,
            "the old acquire must not start the replacement"
        );
    }
}

#[tokio::test]
async fn an_owner_registering_during_admission_prevents_a_second_launch() {
    let mut main = Main::start(opts()).await;
    let (request, held) = main.hold_acquire("late", "blocked").await;
    let file = "/s/original";
    assert_eq!(
        main.acquire("winner", 2, Some(file), true).await["ok"],
        true
    );
    main.reply_ask(&held, json!(false)).await;
    let frame = main.reply_to(request, |_| false).await.unwrap();
    assert_eq!(frame["result"]["ok"], false);
    assert_eq!(main.asks("spawn"), 1);
    assert_eq!(main.owner(file, None).await["tabId"], "winner");
}

#[tokio::test]
async fn a_replayed_acquire_can_only_claim_the_seed_it_checked() {
    let mut main = Main::start(opts()).await;
    let seed = |file: &str| {
        json!({"tabs":[{"tab":"same-id","win":1,"status":"asleep",
        "sessionFile":file,"acquiring":true}]})
    };
    main.call("seed", seed("/s/old")).await;
    let (request, held) = main.hold_acquire("same-id", "blocked").await;
    main.call("releaseTab", json!({"tab":"same-id"})).await;
    main.call("seed", seed("/s/replacement")).await;
    main.reply_ask(&held, json!(false)).await;

    let frame = main.reply_to(request, |_| false).await.unwrap();
    assert_eq!(frame["result"], json!({"ok":false, "added":true}));
    assert_eq!(main.asks("acquired"), 0);
    assert_eq!(
        main.acquire("same-id", 1, Some("/s/replacement"), true)
            .await["ok"],
        true
    );
    assert_eq!(main.asks("spawn"), 0);
    assert_eq!(main.owner("/s/replacement", None).await["winId"], 1);
}

#[tokio::test]
async fn a_failed_local_launch_callback_releases_the_reservation_and_session_file() {
    for question in ["spawn", "acquired", "start"] {
        let mut main = Main::start(opts()).await;
        let (request, held) = main.hold_acquire("failed", question).await;
        main.next += 1;
        let answer = json!({"id":main.next, "method":"hub.answer", "params":{
            "ask":held["ask"], "error":{"message":"factory or hook failed"}
        }})
        .to_string()
            + "\n";
        main.write.write_all(answer.as_bytes()).await.unwrap();

        let frame = main.reply_to(request, |_| false).await.unwrap();
        assert_eq!(
            frame["result"],
            json!({"ok":false, "added":false}),
            "{question}"
        );
        assert_eq!(main.disposed("failed"), 1);
        assert!(main.owner("/s/original", None).await.is_null());
        assert_eq!(main.acquire("failed", 1, None, true).await["ok"], true);
    }
}

/// #635: a bot chat a paired device keeps here runs in the host pool, and so does every worker it opens. No page shows
/// that pool, yet its first worker took the pool's active, visible tab and full channel: agent control read it as
/// looked at by the person and never retired it, and closing it handed the same to the next worker. They start and
/// list unshown now, and an agent's release takes each once no window and no device has it open.
#[tokio::test]
async fn host_pool_workers_start_unshown_and_an_agent_release_takes_them_once_unviewed() {
    const HOST: i64 = super::peer::HOST;
    let workers = ["15f440504e6ab184", "15f44a48f2eab189"];
    let mut main = Main::start(opts()).await;
    // The chat as `peer.rs` acquires it, then its workers as `spawn` does.
    main.acquire("hosted-10", HOST, None, true).await;
    for worker in workers {
        assert_eq!(main.acquire(worker, HOST, None, false).await["ok"], true);
    }
    assert_eq!(main.asks("start"), 2);
    let instance = main.instance;
    let close = |tab: &str| {
        super::ipc_close_tab(
            Some(instance),
            HOST,
            tab.to_owned(),
            None,
            None,
            false,
            super::Only::Unviewed,
        )
    };
    let device_views = |tab: &'static str, views: Vec<u64>| {
        super::on_pool(Some(instance), move |ctx| {
            Box::pin(async move {
                ctx.unwrap()
                    .with(|p| p.entry_mut(tab).unwrap().device_views = views);
            })
        })
    };
    // Agent control reads `active`, `visible` and `viewerCount` from these rows as looked at.
    let looked = |tabs: &Value| -> Vec<String> {
        tabs.as_array()
            .unwrap()
            .iter()
            .filter(|tab| {
                ["active", "visible", "viewerCount"]
                    .iter()
                    .any(|k| tab.get(*k).is_some())
            })
            .map(|tab| tab["tabId"].as_str().unwrap().to_owned())
            .collect()
    };
    let tabs = main.call("tabsForWindow", json!({"win": HOST})).await;
    assert_eq!(tabs.as_array().unwrap().len(), 3, "{tabs}");
    assert_eq!(looked(&tabs), Vec::<String>::new(), "{tabs}");
    assert!(
        !main.items.iter().any(|item| item["k"] == "shown"),
        "{:?}",
        main.items
    );

    assert_eq!(
        main.serve(close(workers[0])).await,
        super::TabClose::Released
    );
    let tabs = main.call("tabsForWindow", json!({"win": HOST})).await;
    assert_eq!(tabs.as_array().unwrap().len(), 2, "{tabs}");
    assert_eq!(looked(&tabs), Vec::<String>::new(), "{tabs}");

    // A paired device has the second open: it stays until the device leaves it.
    main.serve(device_views(workers[1], vec![18])).await;
    assert_eq!(
        main.serve(close(workers[1])).await,
        super::TabClose::Refused
    );
    assert_eq!(main.call("size", json!({})).await, 2);
    main.serve(device_views(workers[1], vec![])).await;
    assert_eq!(
        main.serve(close(workers[1])).await,
        super::TabClose::Released
    );
    assert_eq!(main.call("size", json!({})).await, 1);
}

#[tokio::test]
async fn the_first_tab_of_a_window_is_active_wired_and_started_and_owns_its_session() {
    let mut main = Main::start(opts()).await;
    let result = main.acquire("a", 1, Some("/s/a.jsonl"), false).await;
    assert_eq!(result, json!({"ok": true, "added": true}));
    main.acquire("b", 1, None, false).await;
    let order: Vec<&str> = main.asked.iter().map(|(q, _)| q.as_str()).collect();
    // Blocked, the sidecar and its hook first, as the TypeScript's order was.
    assert_eq!(&order[..3], ["blocked", "spawn", "acquired"]);
    // Neither is deferred, so both start (the second one hidden, in the background).
    assert_eq!(main.asks("start"), 2);
    assert_eq!(
        main.call("sessionOwner", json!({"path": "/s/a.jsonl"}))
            .await,
        json!({"tabId": "a", "winId": 1})
    );
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[0]["active"], true);
    assert_eq!(tabs[0]["visible"], true);
    assert!(tabs[1].get("active").is_none());
    assert_eq!(tabs[1]["unstarted"], true);
    assert!(
        main.items
            .iter()
            .any(|item| item["k"] == "shown" && item["tab"] == "a")
    );
    assert!(
        !main
            .items
            .iter()
            .any(|item| item["k"] == "shown" && item["tab"] == "b")
    );
}

#[tokio::test]
async fn a_deleted_session_or_a_failed_sidecar_is_no_tab() {
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(|q, item| match q {
        "blocked" => json!(item["sessionPath"] == "/s/gone.jsonl"),
        "spawn" => panic!("never asked for a blocked tab"),
        other => default_answer(other, item),
    });
    let result = main.acquire("a", 1, Some("/s/gone.jsonl"), false).await;
    assert_eq!(result, json!({"ok": false, "added": false}));
    assert_eq!(main.call("size", json!({})).await, 0);
    main.answer = Box::new(|q, item| {
        if q == "spawn" {
            // A factory that throws is an ask main answers with an error; the scripted main cannot, so it asks nothing
            // more of the tab: this checks only that a refused spawn leaves no entry.
            return json!({"status": "starting"});
        }
        default_answer(q, item)
    });
    assert_eq!(main.acquire("b", 1, None, false).await["ok"], true);
}

#[tokio::test]
async fn a_host_s_native_delete_records_a_tombstone_of_its_backend_only() {
    use crate::agent::{BackendId, ProviderCliKind};
    let mut main = Main::start(opts()).await;
    let codex = BackendId::ProviderCli(ProviderCliKind::Codex);
    let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    main.call(
        "closeHostDeletedSessions",
        json!({"device": "studio", "paths": ["pool-native-id"], "backend": codex}),
    )
    .await;
    let blocked =
        |backend| crate::sessions::deleted::has_of("pool-native-id", Some("studio"), Some(backend));
    assert!(blocked(codex));
    assert!(!blocked(claude));
}

#[tokio::test]
async fn desktop_failure_preserves_the_process_diagnosis_until_recovery() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    let message = r"exit 1 — missing CLI in C:\Users\test\.momo\bots\스풋";
    let restart = json!({"attempt": 3, "maxAttempts": 3});
    main.feed(
        "a",
        "status",
        json!({
            "status":"error", "message":message, "code":"spawn", "restart":restart,
        }),
    )
    .await;
    let failure = main.sends("TAB_STATUS").pop().unwrap().1;
    assert_eq!(failure["message"], message);
    assert_eq!(failure["code"], "spawn");
    assert_eq!(failure["restart"], restart);
    main.feed("a", "status", json!({"status":"ready"})).await;
    let ready = main.sends("TAB_STATUS").pop().unwrap().1;
    for key in ["message", "code", "restart"] {
        assert!(ready.get(key).is_none());
    }
}

#[tokio::test]
async fn the_status_of_a_ready_tab_with_a_run_reads_running_and_its_end_is_announced() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, Some("/s/a.jsonl"), false).await;
    let feed =
        |event: &str, payload: Value| json!({"tab": "a", "event": event, "payload": payload});
    main.call(
        "feed",
        feed("status", json!({"status": "ready", "failure": null})),
    )
    .await;
    main.call("feed", feed("events", json!([{"type": "agent_start"}])))
        .await;
    let last = main.sends("TAB_STATUS").pop().unwrap();
    assert_eq!(last.0, vec![1]);
    assert_eq!(last.1["status"], "running");
    assert_eq!(last.1["runningSince"], 1_000);
    let before = main.asks("announce");
    main.call(
        "feed",
        feed(
            "events",
            json!([{"type": "agent_end", "messages": [
                {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": " done \n"}]}]}]),
        ),
    )
    .await;
    let announced = &main
        .asked
        .iter()
        .filter(|(q, _)| q == "announce")
        .nth(before)
        .unwrap()
        .1;
    assert_eq!(
        announced["activity"],
        json!({"type": "idle", "tabId": "a", "outcome": {"stopReason": "stop", "reply": "done"}})
    );
    let facts = main.call("resumeFacts", json!({})).await;
    assert_eq!(facts[0]["running"], false);
    assert_eq!(facts[0]["lastRun"]["reply"], "done");
    assert_eq!(main.sends("TAB_STATUS").pop().unwrap().1["status"], "ready");
}

#[tokio::test]
async fn a_window_that_closes_releases_its_tabs_in_the_order_they_came_and_a_viewer_leaves() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, Some("/s/a.jsonl"), false).await;
    main.acquire("b", 1, None, false).await;
    main.acquire("c", 2, None, false).await;
    assert_eq!(
        main.owner("/s/a.jsonl", None).await,
        json!({"tabId": "a", "winId": 1})
    );
    assert_eq!(
        main.call("attachViewer", json!({"win": 1, "tab": "c"}))
            .await,
        true
    );
    // One listener per window, whatever its tabs and viewers.
    let listened: Vec<i64> = main
        .items
        .iter()
        .filter(|item| item["k"] == "listenClosed")
        .filter_map(|item| item["win"].as_i64())
        .collect();
    assert_eq!(listened, vec![1, 2]);
    main.call("windowClosed", json!({"win": 1})).await;
    assert_eq!(main.owner("/s/a.jsonl", None).await, Value::Null);
    let disposed: Vec<&str> = main
        .asked
        .iter()
        .filter(|(q, _)| q == "dispose")
        .filter_map(|(_, item)| item["tab"].as_str())
        .collect();
    assert_eq!(disposed, vec!["a", "b"]);
    assert_eq!(main.call("size", json!({})).await, 1);
    assert_eq!(
        main.call("windowsShowingTab", json!({"tab": "c"})).await,
        json!([2])
    );
    assert_eq!(main.call("releaseTab", json!({"tab": "a"})).await, false);
}

#[tokio::test]
async fn session_file_reports_replace_or_clear_ownership_and_update_tab_status() {
    let mut main = Main::start(opts()).await;
    let first = "/s/first.jsonl";
    let next = "/s/next.jsonl";
    let owner = json!({"tabId": "a", "winId": 1});
    main.acquire("a", 1, None, false).await;
    assert_eq!(main.owner(first, None).await, Value::Null);

    for (file, owners) in [
        (Some(first), [&owner, &Value::Null]),
        (Some(next), [&Value::Null, &owner]),
        (None, [&Value::Null, &Value::Null]),
    ] {
        main.note_session_file("a", file).await;
        let (_, status) = main.sends("TAB_STATUS").pop().unwrap();
        assert_eq!(status["tabId"], "a");
        assert_eq!(status.get("sessionPath"), Some(&json!(file)));
        for (path, expected) in [first, next].into_iter().zip(owners) {
            assert_eq!(&main.owner(path, None).await, expected);
        }
    }
    main.note_session_file("unknown", Some(first)).await;
    assert_eq!(main.owner(first, None).await, Value::Null);
}

#[tokio::test]
async fn only_a_new_session_id_clears_the_acquired_file_until_hydration_reports_it_again() {
    let mut main = Main::start(opts()).await;
    let path = "/s/a.jsonl";
    let owner = json!({"tabId": "a", "winId": 1});
    main.acquire("a", 1, Some(path), false).await;
    for frame in [
        json!({"sessionId": "first", "title": "Resumed"}),
        json!({"title": "Renamed"}),
    ] {
        main.feed("a", "sessionInfoUpdate", frame).await;
        assert_eq!(main.owner(path, None).await, owner);
    }
    main.feed("a", "sessionInfoUpdate", json!({"sessionId": "second"}))
        .await;
    assert_eq!(main.owner(path, None).await, Value::Null);
    main.note_session_file("a", Some(path)).await;
    assert_eq!(main.owner(path, None).await, owner);
}

#[tokio::test]
async fn session_ownership_blocks_foreign_attaches_until_the_current_owner_releases() {
    let mut main = Main::start(opts()).await;
    let path = "/s/a.jsonl";
    let unowned = "/s/other.jsonl";
    let first_owner = json!({"tabId": "a", "winId": 1});
    let next_owner = json!({"tabId": "b", "winId": 1});
    main.acquire("a", 1, Some(path), false).await;
    main.acquire("b", 1, None, false).await;
    assert_eq!(main.owner(path, None).await, first_owner);
    assert_eq!(main.owner(unowned, None).await, Value::Null);
    for (tab, file, expected) in [
        (Some("b"), path, &first_owner),
        (Some("a"), path, &Value::Null),
        (Some("b"), unowned, &Value::Null),
        (None, path, &first_owner),
    ] {
        assert_eq!(&main.foreign_owner(tab, file).await, expected);
    }

    main.note_session_file("b", Some(path)).await;
    assert_eq!(main.owner(path, None).await, next_owner);
    assert_eq!(main.call("releaseTab", json!({"tab": "a"})).await, true);
    assert_eq!(main.owner(path, None).await, next_owner);
    assert_eq!(main.call("releaseTab", json!({"tab": "b"})).await, true);
    assert_eq!(main.owner(path, None).await, Value::Null);
    assert_eq!(main.foreign_owner(Some("a"), path).await, Value::Null);
}

#[tokio::test]
async fn session_owner_liveness_uses_both_tab_status_and_the_hosts_process_fact() {
    let mut main = Main::start(opts()).await;
    let path = "/s/a.jsonl";
    main.acquire("a", 1, None, false).await;
    main.acquire("b", 1, Some(path), true).await;
    main.feed_status("b", "asleep", Value::Null).await;
    assert!(!main.owner_is_live("/s/other.jsonl").await);
    assert!(!main.owner_is_live(path).await);

    for (status, live) in [
        ("starting", true),
        ("ready", true),
        ("restarting", true),
        ("exited", false),
        ("error", false),
    ] {
        main.feed_status("b", status, Value::Null).await;
        assert_eq!(main.owner_is_live(path).await, live, "{status}");
    }
    main.answer = Box::new(|q, item| {
        if q == "facts" {
            json!({"b": {"processAlive": true}})
        } else {
            default_answer(q, item)
        }
    });
    // A health check may report error while the process still holds the session.
    assert!(main.owner_is_live(path).await);
}

#[tokio::test]
async fn a_request_routes_back_to_the_tab_that_raised_it_and_the_first_answer_of_a_shared_tab_wins()
{
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.acquire("b", 1, None, false).await;
    main.call("attachViewer", json!({"win": 2, "tab": "a"}))
        .await;
    let request =
        json!({"type": "extension_ui_request", "id": "r1", "method": "confirm", "title": "Go?"});
    main.call("feed", ask_feed("a", &request)).await;
    // The owner and the viewer both hear it; it is open for a page that loads later, in either window.
    assert_eq!(main.sends("EXTENSION_UI").last().unwrap().0, vec![1, 2]);
    assert_eq!(
        main.call("openRequests", json!({"win": 2})).await,
        json!([{"tabId": "a", "request": request}])
    );
    let id = Some(main.instance);
    assert_eq!(
        super::ipc_extension_ui(id, 2, true).await.unwrap(),
        json!([{"tabId": "a", "request": request}])
    );
    assert_eq!(
        super::ipc_extension_ui(id, -1, true).await.unwrap(),
        json!([])
    );
    assert_eq!(super::ipc_remote_opened(id).await.unwrap(), json!([]));
    main.call("attachViewer", json!({"win": -1, "tab": "b"}))
        .await;
    assert_eq!(main.sends("EXTENSION_UI").len(), 1);
    main.call("attachViewer", json!({"win": -1, "tab": "a"}))
        .await;
    main.call("attachViewer", json!({"win": -1, "tab": "a"}))
        .await;
    let sent = main.sends("EXTENSION_UI");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[1],
        (
            vec![-1],
            json!({"tabId": "a", "request": request, "resent": true})
        )
    );
    assert_eq!(
        main.call("resumeFacts", json!({})).await[0]["awaitingUi"],
        true
    );
    // The late viewer answers first.
    main.call(
        "routeSideChannel",
        json!({"token": 1, "id": "r1", "tab": "a", "frame": {"type": "extension_ui_response", "id": "r1", "confirmed": true}, "responder": -1}),
    )
    .await;
    let settled = |main: &Main, token: u64| {
        main.items
            .iter()
            .find(|item| item["k"] == "settle" && item["token"] == token)
            .cloned()
    };
    // `ask_later` is answered by the same loop, so settle arrives with a later call.
    for _ in 0..10 {
        main.call("size", json!({})).await;
    }
    assert_eq!(settled(&main, 1).unwrap()["value"], true);
    // The owner and the first viewer close the card. The answering window gets no cancel.
    let sent = main.sends("EXTENSION_UI");
    assert_eq!(sent.len(), 3);
    assert_eq!(
        sent[2],
        (
            vec![1, 2],
            json!({"tabId": "a", "request": {"type": "extension_ui_request", "id": "answered:r1", "method": "cancel", "targetId": "r1"}, "answeredElsewhere": true})
        )
    );
    // The other window's late answer is refused with or without a tab id.
    for (token, tab) in [(2, None), (3, Some("a"))] {
        main.call(
            "routeSideChannel",
            json!({"token": token, "id": "r1", "tab": tab, "frame": {"id": "r1"}, "responder": 1}),
        )
        .await;
        main.call("size", json!({})).await;
        let refused = settled(&main, token).unwrap();
        assert_eq!(refused["ok"], false);
        assert_eq!(refused["code"], "already_answered");
    }
    assert_eq!(main.asks("sideChannelLater"), 1);
    assert_eq!(
        main.call("openRequests", json!({"win": 1})).await,
        json!([])
    );
}

#[tokio::test]
async fn a_submitted_work_question_requires_its_tab_in_the_calling_window_and_waits_for_delivery() {
    let mut main = Main::start(opts()).await;
    main.acquire("agent", 1, None, false).await;
    main.call("attachViewer", json!({"win": -4, "tab": "agent"}))
        .await;
    let id = Some(main.instance);
    let question = json!({"type":"extension_ui_request", "id":"pick", "method":"ask", "questions":[{"question":"Choose"}]});
    main.call("feed", ask_feed("agent", &question)).await;
    let response = json!({"type":"extension_ui_response", "id":"pick", "answers":[{"selectedOptions":["first",2], "customInput":"other"}]});
    assert!(
        !super::ipc_answer(id, Some(3), Some("agent".into()), response.clone(), true)
            .await
            .unwrap()
    );
    assert!(
        !super::ipc_answer(
            id,
            Some(1),
            Some("agent".into()),
            json!({"type":"extension_ui_response","id":"pick","confirmed":true}),
            true
        )
        .await
        .unwrap()
    );
    assert_eq!(main.asks("sideChannelLater"), 0);
    let answer = tokio::spawn(super::ipc_answer(
        id,
        Some(-4),
        Some("agent".into()),
        response,
        true,
    ));
    while !answer.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    assert!(answer.await.unwrap().unwrap());
    assert_eq!(main.asks("sideChannelLater"), 1);
    assert_eq!(
        activities(&main, "askClosed")[0]["answered"]["choice"],
        "first, 2, other"
    );
    assert_eq!(
        super::ipc_extension_ui(id, 1, true).await.unwrap(),
        json!([])
    );

    // With no route or explicit tab the ordinary response uses the current live tab, including an old frame without an id.
    let legacy = json!({"type":"extension_ui_response","value":"old"});
    let answer = tokio::spawn(super::ipc_answer(id, Some(1), None, legacy.clone(), false));
    while !answer.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    assert!(answer.await.unwrap().unwrap());
    let (_, sent) = main
        .asked
        .iter()
        .rev()
        .find(|(q, _)| q == "sideChannelLater")
        .unwrap();
    assert_eq!(sent["tab"], "agent");
    assert_eq!(sent["frame"], legacy);
    assert_eq!(sent["untracked"], true);
    assert!(sent.get("actor").is_none());

    let notice = json!({"type":"extension_ui_request", "id":"indexed", "method":"setStatus", "statusKey":"index", "statusText":"Indexed"});
    main.feed(
        "agent",
        "extensionUi",
        json!({"request": notice, "kinds": ask_kinds(false)}),
    )
    .await;
    assert_eq!(
        super::ipc_extension_ui(id, -4, false).await.unwrap(),
        json!([{"tabId":"agent", "request":notice}])
    );
    assert_eq!(
        super::ipc_extension_ui(id, 3, false).await.unwrap(),
        json!([])
    );
}

#[tokio::test]
async fn a_restart_of_the_omp_takes_the_run_and_the_asks_of_its_tab_with_it() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.feed_status("a", "ready", Value::Null).await;
    main.feed_events("a", json!([{"type": "agent_start"}]))
        .await;
    main.feed_question("a", "r1").await;
    let facts = main.call("resumeFacts", json!({})).await;
    assert_eq!(facts[0]["running"], true);
    assert_eq!(facts[0]["awaitingUi"], true);
    main.feed(
        "a",
        "status",
        json!({"status": "restarting", "failure": {"message": "died"}}),
    )
    .await;
    let facts = main.call("resumeFacts", json!({})).await;
    assert_eq!(facts[0]["running"], false);
    assert_eq!(facts[0]["awaitingUi"], false);
    assert_eq!(facts[0]["exits"], 1);
    let status = main.sends("TAB_STATUS").pop().unwrap().1;
    assert_eq!(status["status"], "restarting");
    assert_eq!(status["message"], "died");
    main.feed_status("a", "ready", Value::Null).await;
    assert_eq!(
        main.call("resumeFacts", json!({})).await[0]["awaitingUi"],
        false
    );
    main.call(
        "routeSideChannel",
        json!({"token": 1, "id": "r1", "frame": {"type": "extension_ui_response", "id": "r1"}}),
    )
    .await;
    assert!(
        main.items
            .contains(&json!({"k": "settle", "token": 1, "ok": true, "value": false}))
    );
}

#[tokio::test]
async fn an_approved_quit_preserves_the_saved_windows_without_reading_any_tab_facts() {
    let mut main = Main::start(json!({})).await;
    main.call(
        "setWindowCwd",
        json!({"win":12,"cwd":"/work","register":true}),
    )
    .await;
    main.acquire("one", 12, None, true).await;
    let live = json!({"windows":[12], "stored":null});
    assert_eq!(
        main.try_call("desktopLayoutsToSave", live.clone()).await["error"]["code"],
        "invalid_params"
    );
    let mut quit = live;
    quit["quitApproved"] = json!(true);
    main.asked.clear();
    assert_eq!(main.call("desktopLayoutsToSave", quit).await, Value::Null);
    assert!(main.asked.is_empty());
}

#[tokio::test]
async fn a_saved_layout_restores_its_tabs_and_splits_and_what_is_saved_matches_what_was_restored() {
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(move |q, item| {
        if q == "spawn" {
            return json!({"status": "asleep"});
        }
        default_answer(q, item)
    });
    let layout = json!({
        "version": 1, "activeIndex": 1,
        "tabs": [
            {"cwd": "/work", "kind": "agent", "sessionPath": "/s/a.jsonl"},
            {"cwd": "/work", "kind": "chat", "title": "Audit report"},
            {"cwd": "/work", "kind": "agent", "sessionPath": "/s/c.jsonl", "title": "Fix races"},
        ],
        "split": {"axis": "columns", "ratio": 0.4, "first": {"tabId": "0"}, "second": {"tabId": "1"}},
    });
    assert_eq!(
        main.call("restoreLayout", json!({"win": 1, "layout": layout}))
            .await,
        3
    );
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[0]["tabId"], "t1");
    assert_ne!(tabs[0]["active"], true);
    assert_eq!(tabs[1]["active"], true);
    for tab in [&tabs[0], &tabs[1]] {
        assert_eq!(
            tab["split"],
            json!({"axis":"columns","ratio":0.4,"first":{"tabId":"t1"},"second":{"tabId":"t2"}})
        );
    }
    assert_eq!(tabs[1]["title"], "Audit report");
    assert_eq!(tabs[2]["title"], "Fix races");
    assert_eq!(tabs[2]["status"], "asleep");
    assert!(tabs[2].get("visible").is_none());
    // Only the panes the view shows get a process.
    assert_eq!(main.asks("start"), 2);
    let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    let mut expected = layout;
    expected["tabs"][0]["formerIds"] = json!(["t1"]);
    expected["tabs"][2]["formerIds"] = json!(["t3"]);
    assert_eq!(saved, expected);

    let show = |instance, tab: &str| {
        crate::pool::ipc_set_tab_view(
            Some(instance),
            1,
            tab.into(),
            vec![tab.into()],
            Value::Null,
            None,
            true,
        )
    };
    assert!(main.serve(show(main.instance, "t3")).await);
    let before = main.sends("TAB_STATUS").len();
    main.feed_status("t3", "starting", Value::Null).await;
    let statuses = main.sends("TAB_STATUS");
    assert_eq!(statuses.len(), before + 1);
    assert_eq!(statuses[before].0, vec![1]);
    assert_eq!(statuses[before].1["status"], "starting");

    for tab in ["t1", "t3"] {
        assert!(main.serve(show(main.instance, tab)).await);
    }
    assert_eq!(main.asks("start"), 3);
    let (_, start) = main.asked.iter().rfind(|(q, _)| q == "start").unwrap();
    assert_eq!(start["tab"], "t3");
    assert_eq!(start["sessionFile"], "/s/c.jsonl");
}

#[tokio::test]
async fn restored_worker_keeps_opener_worktree_and_aliases_through_native_promotion() {
    let mut main = Main::start(opts()).await;
    let backend = json!({"kind":"provider_cli","provider":"codex"});
    let tree = json!({"name":"feature","branch":"momo/agent/feature",
        "path":"/work","baseCwd":"/repo","setupPending":true});
    let layout = json!({"version":1,"activeIndex":1,"tabs":[
        {"kind":"agent","cwd":"/work","backend":backend,"sessionPath":"momo-pending-worker",
            "worktree":tree,"openedBy":"momo-pending-bot","agentOpened":true,"formerIds":["original"]},
        {"kind":"agent","cwd":"/bot","backend":backend,"sessionPath":"momo-pending-bot"}
    ]});
    assert_eq!(
        main.call("restoreLayout", json!({"win":1,"layout":layout}))
            .await,
        2
    );
    for (tab, path) in [("t1", "worker-thread"), ("t2", "bot-thread")] {
        main.feed(
            tab,
            "resumeHandle",
            json!({"backend":backend,"nativeId":path}),
        )
        .await;
    }
    let saved = main.call("tabLayoutForWindow", json!({"win":1})).await;
    let child = &saved["tabs"][0];
    assert_eq!(child["openedBy"], "bot-thread");
    assert_eq!(child["sessionPath"], "worker-thread");
    assert_eq!(child["worktree"], tree);
    assert_eq!(child["formerIds"], json!(["t1", "original"]));
    let facts = main.call("resumeFacts", json!({})).await;
    let binding = &facts[0]["workerBinding"];
    assert_eq!(binding["openedBy"], child["openedBy"]);
    assert_eq!(binding["worktree"], child["worktree"]);
    assert_eq!(binding["formerIds"], child["formerIds"]);
}

#[tokio::test]
async fn a_split_of_more_than_four_panes_with_view_leaves_restores_and_saves_as_it_was() {
    let mut main = Main::start(opts()).await;
    let leaf = |index: &str| json!({"tabId": index});
    let view = |index: &str, view: &str| json!({"tabId": index, "view": view});
    let pair = |axis: &str, first: Value, second: Value| json!({"axis": axis, "ratio": 0.5, "first": first, "second": second});
    // Six sessions and three views of the first one: nine panes, nested both ways.
    let split = pair(
        "columns",
        pair(
            "rows",
            pair("columns", leaf("0"), view("0", "files")),
            pair("columns", leaf("1"), view("0", "terminal")),
        ),
        pair(
            "rows",
            pair("columns", leaf("2"), leaf("3")),
            pair(
                "columns",
                leaf("4"),
                pair("rows", leaf("5"), view("0", "preview")),
            ),
        ),
    );
    let tabs: Vec<Value> = (0..6)
        .map(|index| json!({"cwd": "/work", "kind": "agent", "sessionPath": format!("/s/{index}.jsonl")}))
        .collect();
    let layout = json!({"version": 1, "activeIndex": 0, "tabs": tabs, "split": split});
    assert_eq!(
        main.call("restoreLayout", json!({"win": 1, "layout": layout}))
            .await,
        6
    );
    let listed = main.call("tabsForWindow", json!({"win": 1})).await;
    for index in 0..6 {
        assert_eq!(listed[index]["visible"], true, "tab {index} is a pane");
    }
    assert_eq!(
        listed[0]["split"]["first"]["first"]["second"],
        json!({"tabId": "t1", "view": "files"})
    );
    let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(saved["split"], layout["split"]);
    // A view the build does not know, or a pane twice, is refused whole: the window shows its tab alone.
    for broken in [
        pair("columns", leaf("0"), view("1", "sketch")),
        pair("columns", view("0", "files"), view("0", "files")),
    ] {
        let mut main = Main::start(opts()).await;
        let layout =
            json!({"version": 1, "activeIndex": 0, "tabs": [tabs[0], tabs[1]], "split": broken});
        main.call("restoreLayout", json!({"win": 1, "layout": layout}))
            .await;
        let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
        assert!(saved.get("split").is_none(), "{broken}");
    }
}

#[tokio::test]
async fn a_pending_wsl_tab_recovers_its_reservation_without_its_old_live_tab_id() {
    let mut main = Main::start(opts()).await;
    let tag = "0123456789abcdef0123456789abcdef";
    main.answer = Box::new(move |q, item| {
        let mut answer = default_answer(q, item);
        if q == "facts" {
            answer["t1"]["wslTabTag"] = json!(tag);
        }
        answer
    });
    let layout = json!({"version":1,"activeIndex":0,"tabs":[{"cwd":"/work","kind":"agent","wslTabTag":tag}]});
    main.call("restoreLayout", json!({"win": 1, "layout":layout}))
        .await;
    let (_, spawn) = main.asked.iter().find(|(q, _)| q == "spawn").unwrap();
    assert_eq!(spawn["tab"], "t1");
    assert_eq!(spawn["restorePending"], true);
    assert_eq!(spawn["wslTabTag"], tag);
    let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(saved["tabs"][0]["wslTabTag"], tag);
}

/// A tab closed while the window's layout waits on main's facts is left out of the saved layout, instead of the hub
/// thread panicking on it ("a listed tab is in the pool") and the core restarting under every caller (the Windows
/// native smoke's new-tab shortcut, v0.13.4).
#[tokio::test]
async fn a_tab_closed_while_the_layout_reads_its_facts_is_left_out_not_a_panic() {
    let mut main = Main::start(opts()).await;
    for (tab, file) in [("a", "/s/a.jsonl"), ("b", "/s/b.jsonl")] {
        main.call(
            "acquire",
            json!({"cwd": "/work", "win": 1, "tab": tab, "kind": "agent", "fresh": false, "sessionPath": file}),
        )
        .await;
    }
    // The layout request goes out, and its `facts` question is held unanswered.
    main.next += 1;
    let layout_id = main.next;
    let line = json!({"id": layout_id, "method": "hub.call",
                      "params": {"to": main.instance, "method": "tabLayoutForWindow", "params": {"win": 1, "now": 1_000}}})
    .to_string()
        + "\n";
    main.write.write_all(line.as_bytes()).await.unwrap();
    let held = main
        .reply_to(layout_id, |item| item["q"] == "facts")
        .await
        .expect_err("the layout waits on its facts");
    // Meanwhile the person closes tab "a".
    assert_eq!(main.call("releaseTab", json!({"tab": "a"})).await, true);
    main.reply_ask(&held, default_answer("facts", &held)).await;
    // Before the fix the hub thread panicked here and never answered: fail instead of hanging.
    let frame = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        main.reply_to(layout_id, |_| false),
    )
    .await
    .expect("the hub answered the layout")
    .unwrap();
    assert_eq!(frame["ok"], true, "{frame}");
    let saved = &frame["result"];
    let tabs = saved["tabs"].as_array().unwrap();
    assert_eq!(tabs.len(), 1, "{saved}");
    assert_eq!(tabs[0]["sessionPath"], "/s/b.jsonl");
    assert_eq!(saved["activeIndex"], 0);
    // The hub is still answering.
    assert_eq!(main.call("tabIds", json!({})).await, json!(["b"]));
}

#[tokio::test]
async fn local_lane_follows_open_replacement_and_exit_and_only_its_viewers_can_read_it() {
    let mut main = Main::start(opts()).await;
    let id = Some(main.instance);
    let first = format!("deferred-lane-{}", main.instance);
    let next = format!("replacement-lane-{}", main.instance);
    let ready = json!({"status":"ready", "cwd":"/canonical/work", "message":"recovered"});
    main.call("seed", json!({"tabs":[
        {"tab":"a","win":1,"kind":"agent","status":"ready","cwd":"/canonical/work","statusPayload":ready,"lane":first},
        {"tab":"remote","win":2,"device":"host","kind":"agent","status":"ready","cwd":"/peer","statusPayload":ready}
    ]})).await;
    main.call("attachViewer", json!({"win":-4,"tab":"a"})).await;
    let lane_for =
        |win, tab: Option<&str>| super::ipc_command_target(id, win, tab.map(str::to_owned));

    // The tab has a directory and a complete status even before its deferred lane opens.
    assert_eq!(super::ipc_status(id, 1).await.unwrap(), ready.clone());
    assert_eq!(super::ipc_status(id, -4).await.unwrap(), ready);
    assert_eq!(
        main.serve(super::ipc_status(id, 2)).await,
        json!({"status":"ready","cwd":"/work"})
    );
    assert!(lane_for(1, None).await.unwrap().is_none());
    let first_task = crate::sidecar::register_test_live_lane(&first, Default::default());
    super::route(&first);
    assert!(lane_for(1, None).await.unwrap().is_some());
    assert!(lane_for(-4, Some("a")).await.unwrap().is_some());
    assert!(lane_for(2, Some("a")).await.unwrap().is_none());

    // An already-open replacement binds when it is named. The old inbox closing cannot clear it.
    let next_task = crate::sidecar::register_test_live_lane(&next, Default::default());
    super::route(&next);
    main.feed("a", "lane", json!(next)).await;
    super::lane_ended(&first);
    crate::sidecar::unregister_test_lane(&first);
    first_task.await.unwrap();
    assert!(lane_for(1, Some("a")).await.unwrap().is_some());
    super::lane_ended(&next);
    assert!(lane_for(1, None).await.unwrap().is_none());
    crate::sidecar::unregister_test_lane(&next);
    next_task.await.unwrap();
}

#[tokio::test]
async fn page_commands_wait_on_the_original_start_and_refuse_detached_viewers() {
    use futures_util::FutureExt;

    let mut main = Main::start(opts()).await;
    let id = Some(main.instance);
    let name = format!("rpc-start-{}", main.instance);
    let task = crate::sidecar::register_test_live_lane(&name, Default::default());
    main.call("seed", json!({"tabs":[
        {"tab":"a","win":1,"kind":"agent","status":"starting","cwd":"/work","sessionFile":"/s/start.jsonl","lane":name},
        {"tab":"b","win":1,"kind":"agent","status":"ready","cwd":"/work"}
    ]})).await;
    super::route(&name);
    main.call("attachViewer", json!({"win":-4,"tab":"a"})).await;
    let select = |tab: &str| json!({"win":1,"focused":tab,"visible":[tab]});
    main.call("setTabView", select("a")).await;
    let mut owner = std::pin::pin!(super::ipc_command_target(id, 1, None));
    let mut viewer = std::pin::pin!(super::ipc_command_target(id, -4, Some("a".into())));
    let mut turn = std::pin::pin!(super::reserve_turn(id, 1, None));
    assert!(owner.as_mut().now_or_never().is_none());
    assert!(viewer.as_mut().now_or_never().is_none());
    assert!(turn.as_mut().now_or_never().is_none());
    let running = json!({"path":"/s/start.jsonl"});
    assert_eq!(main.call("sessionRunning", running.clone()).await, true);
    main.call("setTabView", select("b")).await;
    main.call("detachViewer", json!({"win":-4,"tab":"a"})).await;
    main.feed_status("a", "restarting", Value::Null).await;
    assert!(owner.as_mut().now_or_never().is_none());
    assert!(turn.as_mut().now_or_never().is_none());
    main.feed_status("a", "ready", Value::Null).await;
    assert!(
        matches!(owner.await.unwrap(), Some(super::CommandTarget::Local(tab, _)) if tab == "a")
    );
    assert_eq!(viewer.await.err().unwrap().code, "sidecar_not_connected");
    let ticket = turn.await.unwrap().unwrap();
    assert_eq!(ticket.tab, "a");
    ticket.finish(true).await.unwrap();
    assert_eq!(main.call("sessionRunning", running.clone()).await, false);

    main.feed_status("a", "starting", Value::Null).await;
    let mut turn = std::pin::pin!(super::reserve_turn(id, 1, Some("a".into())));
    assert!(turn.as_mut().now_or_never().is_none());
    assert_eq!(main.call("sessionRunning", running.clone()).await, true);
    main.feed_status("a", "error", Value::Null).await;
    assert_eq!(turn.await.err().unwrap().code, "sidecar_not_connected");
    assert_eq!(main.call("sessionRunning", running).await, false);
    super::lane_ended(&name);
    crate::sidecar::unregister_test_lane(&name);
    task.await.unwrap();
}

#[tokio::test]
async fn pool_turns_protect_only_the_visible_entry_and_send_once() {
    let mut main = Main::start(opts()).await;
    let id = Some(main.instance);
    let lane = format!("turn-lane-{}", main.instance);
    let mut sent = crate::sidecar::register_test_command_lane(&lane);
    main.call(
        "seed",
        json!({"tabs":[{"tab":"turn","win":1,"kind":"agent","status":"ready",
        "cwd":"/work","sessionFile":"/s/pool.jsonl","lane":lane}]}),
    )
    .await;
    super::route(&lane);
    let reserve = |win| super::reserve_turn(id, win, Some("turn".into()));
    assert!(reserve(2).await.unwrap().is_none());
    let first = reserve(1).await.unwrap().unwrap();
    let second = reserve(1).await.unwrap().unwrap();
    let running = json!({"path":"/s/pool.jsonl"});
    assert_eq!(main.call("sessionRunning", running.clone()).await, true);
    first.finish(false).await.unwrap();
    assert_eq!(main.call("sessionRunning", running.clone()).await, true);

    let command =
        |kind| json!({"type":kind,"id":"untrusted","message":"hello","deliveryId":"held-1"});
    let timeout = std::time::Duration::from_secs(2);
    assert_eq!(
        first
            .send(command("prompt"), timeout, None, None)
            .await
            .unwrap_err()
            .code,
        "sidecar_not_connected"
    );
    assert_eq!(
        second
            .send(command("get_state"), timeout, None, None)
            .await
            .unwrap_err()
            .code,
        "invalid_params"
    );
    let response = second
        .send(command("follow_up"), timeout, None, None)
        .await
        .unwrap();
    let sent_command = sent.recv().await.unwrap();
    assert_eq!(sent_command["id"], response["id"]);
    assert!(response["id"].as_str().unwrap().starts_with("gui-m-page-"));
    assert_eq!(
        sent_command,
        json!({"type":"follow_up","id":response["id"],"message":"hello"})
    );
    second.finish(false).await.unwrap();
    assert_eq!(main.call("sessionRunning", running.clone()).await, true);
    assert_eq!(
        second
            .send(command("steer"), timeout, None, None)
            .await
            .unwrap_err()
            .code,
        "sidecar_not_connected"
    );
    second.finish(true).await.unwrap();
    assert_eq!(main.call("sessionRunning", running).await, false);
    assert!(sent.try_recv().is_err());
    crate::sidecar::unregister_test_lane(&lane);
}

#[tokio::test]
async fn local_folders_survive_sleep_changes_and_reseed_without_a_facts_callback() {
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(|q, item| match q {
        "spawn" => json!({"cwd":"/resolved", "status":"asleep"}),
        "adoptCwd" => json!(true),
        _ => default_answer(q, item),
    });
    main.acquire("a", 4, None, true).await;
    let before = main.asks("facts");
    assert_eq!(
        main.call("workspaceDirs", json!({})).await,
        json!(["/resolved"])
    );
    main.feed("a", "cwd", json!("/predicted")).await;
    assert_eq!(main.tab_fact(4, "a", "cwd").await, "/predicted");
    main.feed("a", "status", json!({"status":"ready","cwd":"/running","statusPayload":{"status":"ready","cwd":"/running"}})).await;
    assert_eq!(
        main.call("summaryFacts", json!({"tab":"a"})).await["cwd"],
        "/running"
    );
    main.call("adoptSessionCwd", json!({"tab":"a","cwd":"/switched"}))
        .await;
    assert_eq!(
        main.call("resumeFacts", json!({})).await[0]["cwd"],
        "/switched"
    );
    assert_eq!(main.asks("facts"), before);

    let mut next = Main::start(opts()).await;
    next.call(
        "seed",
        json!({"tabs":[
            {"tab":"a","win":4,"status":"asleep","cwd":"/switched"},
            {"tab":"remote","win":4,"device":"peer","status":"ready","cwd":"/stale"}
        ]}),
    )
    .await;
    let list = next.call("tabsForWindow", json!({"win":4})).await;
    assert_eq!(list[0]["cwd"], "/switched");
    assert_eq!(list[1]["cwd"], "/work");
    let facts: Vec<_> = next
        .asked
        .iter()
        .filter(|(q, _)| q == "facts")
        .map(|(_, item)| &item["tabs"])
        .collect();
    assert_eq!(facts, [&json!(["remote"])]);
}

#[tokio::test]
async fn a_new_core_is_seeded_with_the_tabs_main_holds() {
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs": [
            {"tab": "a", "win": 1, "device": null, "hosted": false, "kind": "agent", "status": "ready", "full": [1], "views": [],
             "sessionFile": "/s/a.jsonl"},
            {"tab": "b", "win": 1, "device": "host", "hosted": false, "kind": "chat", "status": "asleep", "full": [], "views": [],
             "sessionFile": "/s/a.jsonl"},
        ]}),
    )
    .await;
    assert_eq!(main.call("tabIds", json!({})).await, json!(["a", "b"]));
    assert_eq!(
        main.call("activeTabForWindow", json!({"win": 1})).await,
        "a"
    );
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[1]["device"], "host");
    assert_eq!(tabs[1]["kind"], "chat");
    // The files the tabs held own them again; the same path on a device is another file.
    assert_eq!(
        main.call("sessionOwner", json!({"path": "/s/a.jsonl"}))
            .await,
        json!({"tabId": "a", "winId": 1})
    );
    assert_eq!(
        main.call(
            "sessionOwner",
            json!({"path": "/s/a.jsonl", "device": "host"})
        )
        .await["tabId"],
        "b"
    );
    // The window's closing still releases what was seeded.
    main.call("windowClosed", json!({"win": 1})).await;
    assert_eq!(main.call("size", json!({})).await, 0);
}

#[tokio::test]
async fn a_seeded_tab_keeps_its_close_turn_but_an_old_cores_fence_never_releases_it() {
    let mut old = Main::start(opts()).await;
    old.acquire("a", 1, Some("/s/a.jsonl"), true).await;
    old.acquire("b", 1, None, true).await;
    old.feed_status("b", "ready", Value::Null).await;
    let before = old.close_turn(1, "b").await;
    // The next core is seeded with the tabs main holds, in acquisition order (`SidecarPool.#reseed`).
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs": [
            {"tab": "a", "win": 1, "kind": "agent", "status": "asleep", "full": [1], "views": [], "sessionFile": "/s/a.jsonl"},
            {"tab": "b", "win": 1, "kind": "agent", "status": "ready", "full": [], "views": []},
        ]}),
    )
    .await;
    let after = main.close_turn(1, "b").await;
    assert_eq!(after["entry"], before["entry"]);
    assert_eq!(after["turn"], before["turn"]);
    assert!(after["pool"].as_u64() > before["pool"].as_u64());
    // The fence names the core that listed it: the next core's tab is not the one the old fence read.
    assert!(!main.can_release("b", &before).await);
    assert!(main.can_release("b", &after).await);
    assert!(main.release_turn("b", &after).await);
    assert_eq!(main.call("size", json!({})).await, 1);
}

#[tokio::test]
async fn a_seeded_tab_keeps_who_opened_it_for_the_devices_and_the_next_layout() {
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs": [
            {"tab": "boss", "win": 1, "device": null, "hosted": false, "kind": "agent", "status": "ready", "full": [1],
             "views": [], "sessionFile": "/s/boss.jsonl"},
            {"tab": "kid", "win": 1, "device": null, "hosted": false, "kind": "agent", "status": "ready", "full": [],
             "views": [], "sessionFile": "/s/kid.jsonl", "openedBy": "boss", "openedBySession": "/s/boss.jsonl"},
            {"tab": "old", "win": 1, "device": null, "hosted": false, "kind": "agent", "status": "asleep", "full": [],
             "views": [], "sessionFile": "/s/old.jsonl", "openedBy": null, "openedBySession": "/s/boss.jsonl"},
        ]}),
    )
    .await;
    assert_eq!(
        main.call("sessionOpeners", json!({})).await,
        json!([
            ["/s/kid.jsonl", "/s/boss.jsonl"],
            ["/s/old.jsonl", "/s/boss.jsonl"]
        ])
    );
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[1]["openedBy"], "boss");
    let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(saved["tabs"][1]["openedBy"], "/s/boss.jsonl");
    assert_eq!(saved["tabs"][2]["openedBy"], "/s/boss.jsonl");
}

#[tokio::test]
async fn reseed_preserves_tab_backend_so_reselecting_same_cli_backend_is_a_noop() {
    let mut main = Main::start(opts()).await;
    let claude = json!({"kind": "provider_cli", "provider": "claude_code"});
    main.call(
        "seed",
        json!({"tabs": [
            {
                "tab": "cli-tab",
                "win": 1,
                "device": null,
                "hosted": false,
                "kind": "agent",
                "status": "ready",
                "backend": claude,
                "full": [1],
                "views": [],
                "sessionFile": "/s/cli.jsonl",
            }
        ]}),
    )
    .await;

    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[0]["backend"], claude);

    // Re-selecting the same CLI backend after a core reseed MUST be a strict no-op:
    // answers "unchanged" and NEVER asks main for `switchBackend` (which would reset the session).
    let noop = main
        .call(
            "setTabBackend",
            json!({"win": 1, "tab": "cli-tab", "backend": claude}),
        )
        .await;
    // R11 P2-9: A no-op answers `"unchanged"`, so main neither commits nor bumps its selection version.
    assert_eq!(noop, "unchanged");
    assert!(
        !main
            .asked
            .iter()
            .any(|(method, _)| method == "switchBackend"),
        "re-selecting the same CLI backend after reseed must NOT call switchBackend"
    );
}

#[tokio::test]
async fn acquiring_a_child_saves_its_qualified_opener_in_the_first_layout() {
    let mut main = Main::start(opts()).await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 1, "tab": "boss", "device": "studio", "sessionPath": "/s/boss.jsonl"}),
    )
    .await;
    main.acquire("unrelated", 2, Some("/s/boss.jsonl"), false)
        .await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 2, "tab": "child", "sessionPath": "/s/child.jsonl", "opener": "boss", "wt": true}),
    )
    .await;
    let saved = &main
        .asked
        .iter()
        .find(|(q, item)| q == "onWindowTabsChanged" && item["acquire"] == "child")
        .unwrap()
        .1["layout"]["tabs"][1];
    assert_eq!(saved["openedBy"], "/s/boss.jsonl");
    assert_eq!(saved["openedByDevice"], "studio");
    assert!(saved.get("device").is_none());
    assert_eq!(main.call("sessionOpeners", json!({})).await, json!([]));

    main.call("setTabOpener", json!({"tab": "child", "opener": null}))
        .await;
    let saved = main.call("tabLayoutForWindow", json!({"win": 2})).await;
    assert_eq!(saved["tabs"].as_array().unwrap().len(), 2);
    assert!(saved["tabs"][1].get("openedBy").is_none());
    assert!(saved["tabs"][1].get("openedByDevice").is_none());
}

#[tokio::test]
async fn an_agent_opened_tab_without_an_opener_says_so_across_relaunch_and_reseed() {
    // #162: a join's view of a session held elsewhere nests under nobody, yet an agent opened it: the window must
    // hear so (`agentOpened`), or its top tab strip shows a tab the person never opened.
    let mut main = Main::start(opts()).await;
    main.acquire("mine", 1, Some("/s/mine.jsonl"), false).await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 1, "tab": "view", "device": "mac-mini",
               "sessionPath": "/s/agent-d4ac7752.jsonl", "agentOpened": true}),
    )
    .await;
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert!(tabs[0].get("agentOpened").is_none(), "the person's own tab");
    assert_eq!(tabs[1]["agentOpened"], true);
    assert!(tabs[1].get("openedBy").is_none());
    assert!(tabs[1].get("openedBySession").is_none());
    // Main keeps it for a new core's seed.
    assert!(
        main.items.iter().any(|item| item["k"] == "opener"
            && item["tab"] == "view"
            && item["agentOpened"] == true)
    );
    // The saved layout keeps it, and a relaunch's restore brings it back off the strip.
    let saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert!(saved["tabs"][0].get("agentOpened").is_none());
    assert_eq!(saved["tabs"][1]["agentOpened"], true);
    let mut relaunched = Main::start(opts()).await;
    relaunched
        .call("restoreLayout", json!({"win": 1, "layout": saved}))
        .await;
    let tabs = relaunched.call("tabsForWindow", json!({"win": 1})).await;
    assert!(tabs[0].get("agentOpened").is_none());
    assert_eq!(tabs[1]["agentOpened"], true);
    // A new core seeded from main's handles keeps it too.
    let mut seeded = Main::start(opts()).await;
    seeded
        .call(
            "seed",
            json!({"tabs": [
                {"tab": "mine", "win": 1, "device": null, "hosted": false, "kind": "agent", "status": "ready",
                 "full": [1], "views": [], "sessionFile": "/s/mine.jsonl"},
                {"tab": "view", "win": 1, "device": "mac-mini", "hosted": false, "kind": "agent", "status": "ready",
                 "full": [], "views": [], "sessionFile": "/s/agent-d4ac7752.jsonl", "agentOpened": true},
            ]}),
        )
        .await;
    let tabs = seeded.call("tabsForWindow", json!({"win": 1})).await;
    assert!(tabs[0].get("agentOpened").is_none());
    assert_eq!(tabs[1]["agentOpened"], true);
}

#[tokio::test]
async fn an_agent_s_answer_claims_the_ask_and_no_other_answer_lands_until_it_is_released() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    let request =
        json!({"type": "extension_ui_request", "id": "r1", "method": "confirm", "title": "Go?"});
    main.call(
        "feed",
        json!({"tab": "a", "event": "extensionUi",
               "payload": {"request": request, "kinds": {"blocking": true, "signIn": false, "approval": false}}}),
    )
    .await;
    assert_eq!(
        main.call("isRequestOpen", json!({"tab": "a", "id": "r1"}))
            .await,
        true
    );
    let claim = main
        .call("claimRequest", json!({"tab": "a", "id": "r1"}))
        .await;
    assert!(claim.as_u64().is_some());
    // Taken once: a second claim and an answer with no claim are refused.
    assert_eq!(
        main.call("claimRequest", json!({"tab": "a", "id": "r1"}))
            .await,
        Value::Null
    );
    let refused = main.try_call("guardAsk", json!({"id": "r1"})).await;
    assert_eq!(refused["ok"], false);
    assert_eq!(refused["error"]["code"], "being_answered", "{refused}");
    assert_eq!(
        main.try_call("guardAsk", json!({"id": "r1", "claim": claim}))
            .await["ok"],
        true
    );
    // A device viewing the tab is refused the same way.
    let device = main
        .try_call("deviceAnswer", json!({"tab": "a", "frame": {"type": "extension_ui_response", "id": "r1"}, "view": 1, "token": 9}))
        .await;
    assert_eq!(device["ok"], false);
    // Released: anyone may answer again, and the claim can be taken anew.
    main.call("releaseRequest", json!({"id": "r1", "claim": claim}))
        .await;
    assert_eq!(
        main.try_call("guardAsk", json!({"id": "r1"})).await["ok"],
        true
    );
    assert!(
        main.call("claimRequest", json!({"tab": "a", "id": "r1"}))
            .await
            .as_u64()
            .is_some()
    );
}

#[tokio::test]
async fn a_shell_line_typed_in_the_start_tab_makes_it_a_tab_of_its_own() {
    let mut main = Main::start(opts()).await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 1, "tab": "start", "kind": "agent", "fresh": true, "placeholder": true}),
    )
    .await;
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(tabs[0]["placeholder"], true);
    // A `bash` or `eval` the tab ran (main's TYPED_COMMANDS) starts no agent turn, so `agent_start` never clears
    // the start tab's mark; the window's housekeeping would then close the tab, and with it a host tool call its omp
    // still waits on (an momo_session_open from it never answered: e2e probes 44523723439, 44523730496).
    main.call("noteUnstarted", json!({"tab": "start", "unstarted": false}))
        .await;
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert!(tabs[0].get("unstarted").is_none());
    assert_eq!(tabs[0]["placeholder"], false);
}

#[tokio::test]
async fn a_failed_worker_is_continuing_while_its_account_switch_prepares_a_retry() {
    let mut main = Main::start(opts()).await;
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    let error = "Your workspace is out of credits. Add credits to continue.";
    main.feed_events("child", json!([
        {"type":"agent_start"},
        {"type":"agent_end", "messages":[{"role":"assistant","stopReason":"error","errorMessage":error}]}
    ])).await;
    let token = main
        .call("pendingStart", json!({"tab":"child","active":true}))
        .await;
    let snapshot = main.call("controlTabs", json!({})).await;
    assert_eq!(snapshot[0]["tabs"][0]["resuming"], true);
    assert_eq!(snapshot[0]["tabs"][0]["lastRun"]["errorMessage"], error);
    main.call(
        "pendingStart",
        json!({"tab":"child","active":false,"token":token}),
    )
    .await;
    let snapshot = main.call("controlTabs", json!({})).await;
    assert_ne!(snapshot[0]["tabs"][0]["resuming"], true);
    assert_eq!(snapshot[0]["tabs"][0]["lastRun"]["errorMessage"], error);
}

#[tokio::test]
async fn the_control_snapshot_reads_every_window_s_tabs_and_their_facts_in_one_call() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.acquire("b", 1, None, false).await;
    main.acquire("c", 2, None, false).await;
    main.call("attachViewer", json!({"win": 1, "tab": "c"}))
        .await;
    main.call(
        "noteDraft",
        json!({"tab": "b", "win": 1, "command": "set_next_prompt_draft", "empty": false}),
    )
    .await;
    let windows = main.call("controlTabs", json!({})).await;
    let windows = windows.as_array().unwrap();
    assert_eq!(windows.len(), 2);
    for window in windows {
        let win = window["win"].as_i64().unwrap();
        let mut rows = window["tabs"].as_array().unwrap().clone();
        for row in &mut rows {
            let control = row.as_object_mut().unwrap().remove("control").unwrap();
            let tab = row["tabId"].clone();
            assert_eq!(
                control["facts"],
                main.call("tabFacts", json!({"tab": tab})).await
            );
            assert_eq!(
                control["formerIds"],
                main.call("formerTabIds", json!({"tab": tab})).await
            );
            assert_eq!(
                control["hasDraft"],
                main.call("hasDraft", json!({"tab": tab})).await
            );
            assert_eq!(
                control["owner"],
                main.call("windowOfTab", json!({"tab": tab})).await
            );
        }
        assert_eq!(
            Value::Array(rows),
            main.call("tabsForWindow", json!({"win": win})).await
        );
        assert_eq!(
            window["asks"],
            main.call("openRequests", json!({"win": win})).await
        );
    }
    // The viewer's window lists the tab it views; its owner is the other window.
    let viewed = &windows[0]["tabs"][2];
    assert_eq!(
        (
            viewed["tabId"].as_str(),
            viewed["control"]["owner"].as_i64()
        ),
        (Some("c"), Some(2))
    );
    assert_eq!(windows[0]["tabs"][1]["control"]["hasDraft"], true);
}

// These timers must run on the test thread. serve_conn sends calls to the process-wide
// hub thread, whose real clock cannot be advanced by this runtime.
thread_local! {
    static TIMER_EVENTS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
}

async fn timer_pool() -> super::state::Ctx {
    let id = NEXT_INSTANCE.fetch_add(1, Ordering::SeqCst);
    let owner = crate::hub::Local {
        ask: |_, q, item| {
            let answer = if q == "rpc" {
                TIMER_EVENTS
                    .with_borrow_mut(|events| events.push(json!({"k":"rpc","tab":item["tab"]})));
                json!({"success": true, "data": {"isSettled": true, "isStreaming": false,
                    "hasPendingAsyncWork": false, "messageCount": 4,
                    "queuedMessages": {"steering": [], "followUp": ["x"]}}})
            } else {
                default_answer(q, &item)
            };
            Box::pin(async move { Ok(answer) })
        },
        push: |_, item| TIMER_EVENTS.with_borrow_mut(|events| events.push(item)),
    };
    crate::hub::open_local(
        &super::KIND,
        id,
        &json!({"layoutVersion":1,"maxFormerTabIds":8,
        "stopSessionWaitMs":50,"settleDiagnosticMs":100}),
        owner,
    )
    .unwrap();
    let ctx = super::ctx_of(id).unwrap();
    ctx.with(|pool| pool.now = 1_000);
    for tab in ["a", "b"] {
        let args = super::windows::Acquire {
            cwd: "/work".into(),
            win: 1,
            tab: tab.into(),
            session_path: Some(format!("/s/{tab}.jsonl")),
            kind: "agent".into(),
            ..Default::default()
        };
        assert!(ctx.acquire(args, None).await.unwrap().0);
        ctx.feed(
            tab,
            "status",
            &json!({"status":"ready","failure":null}),
            false,
        )
        .await
        .unwrap();
        ctx.feed(tab, "events", &json!([{"type":"agent_start"}]), false)
            .await
            .unwrap();
    }
    ctx
}

fn timer_events(kind: &str) -> Vec<Value> {
    TIMER_EVENTS.with_borrow(|events| {
        events
            .iter()
            .filter(|item| item["k"] == kind)
            .cloned()
            .collect()
    })
}

async fn advance_pool(ms: u64) {
    crate::hub::run_here();
    tokio::time::advance(std::time::Duration::from_millis(ms)).await;
    tokio::task::yield_now().await;
    crate::hub::run_here();
}

#[tokio::test(start_paused = true)]
async fn a_stop_whose_run_never_ends_fails_session_running_on_the_core_s_clock_and_one_that_ends_settles_once()
 {
    let ctx = timer_pool().await;
    ctx.stop_session(1, Some("/s/a.jsonl"), None, None)
        .await
        .unwrap();
    ctx.stop_session(2, Some("/s/b.jsonl"), None, None)
        .await
        .unwrap();
    advance_pool(49).await;
    assert!(timer_events("settle").is_empty());
    ctx.feed(
        "b",
        "events",
        &json!([{"type":"agent_end","messages":[]}]),
        false,
    )
    .await
    .unwrap();
    assert_eq!(timer_events("settle").len(), 1);
    advance_pool(1).await;
    let settles = timer_events("settle");
    assert_eq!(settles.len(), 2, "{settles:?}");
    assert_eq!(settles[0]["token"], 2);
    assert_eq!(settles[0]["ok"], true);
    assert_eq!(settles[1]["token"], 1);
    assert_eq!(settles[1]["code"], "session_running");
    assert!(timer_events("stopTimer").is_empty());
    advance_pool(50).await;
    assert_eq!(timer_events("settle"), settles);
}

/// A pool call on main's clock `now`.
async fn call_at(main: &mut Main, now: i64, method: &str, mut params: Value) -> Value {
    params["now"] = json!(now);
    let to = main.instance;
    main.request(
        "hub.call",
        json!({"to": to, "method": method, "params": params}),
    )
    .await
}

#[tokio::test]
async fn a_tab_seen_after_its_last_run_ended_is_named_and_one_that_ran_again_since_is_not() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, Some("/s/a.jsonl"), false).await;
    main.acquire("b", 1, Some("/s/b.jsonl"), false).await;
    let run = |tab: &str, event: Value| json!({"tab": tab, "event": "events", "payload": [event]});
    let end = json!({"type": "agent_end", "messages": [
        {"role": "assistant", "stopReason": "stop", "content": [{"type": "text", "text": "done"}]}]});
    for tab in ["a", "b"] {
        let ready =
            json!({"tab": tab, "event": "status", "payload": {"status": "ready", "failure": null}});
        call_at(&mut main, 1, "feed", ready).await;
        call_at(
            &mut main,
            1,
            "feed",
            run(tab, json!({"type": "agent_start"})),
        )
        .await;
        call_at(&mut main, 1, "feed", run(tab, end.clone())).await;
    }
    assert_eq!(main.call("seenSinceRun", json!({})).await, json!([]));
    call_at(&mut main, 2, "tabSeen", json!({"tab": "a"})).await;
    call_at(&mut main, 2, "tabSeen", json!({"tab": "b"})).await;
    call_at(
        &mut main,
        3,
        "feed",
        run("b", json!({"type": "agent_start"})),
    )
    .await;
    call_at(&mut main, 3, "feed", run("b", end)).await;
    assert_eq!(main.call("seenSinceRun", json!({})).await, json!(["a"]));
    // `tab:seen-since-run` reads the same pool in the core, with no call of main's.
    assert_eq!(
        crate::pool::ipc_seen_since_run(Some(main.instance))
            .await
            .unwrap(),
        json!(["a"])
    );
}

#[tokio::test]
async fn tab_reorder_from_a_window_reorders_its_tabs_in_the_core_and_main_saves_the_layout() {
    let mut main = Main::start(opts()).await;
    for (tab, win) in [("a", 1), ("x", 2), ("b", 1), ("c", 1)] {
        main.acquire(tab, win, None, true).await;
    }
    let ids = |rows: Value| -> Vec<String> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["tabId"].as_str().unwrap().to_string())
            .collect()
    };
    let order = |ids: &[&str]| ids.iter().map(|id| (*id).to_string()).collect::<Vec<_>>();
    // An order naming another window's tab, missing one, or naming one twice is refused and changes nothing.
    for refused in [&["c", "b", "x"][..], &["c", "b"], &["c", "b", "a", "a"]] {
        let reordered =
            crate::pool::ipc_reorder_window_tabs(Some(main.instance), 1, order(refused))
                .await
                .unwrap();
        assert!(!reordered, "{refused:?}");
    }
    assert_eq!(
        ids(main.call("tabsForWindow", json!({"win": 1})).await),
        ["a", "b", "c"]
    );
    // A pool main never opened has no tabs to reorder.
    assert!(
        !crate::pool::ipc_reorder_window_tabs(Some(u64::MAX), 1, order(&["a"]))
            .await
            .unwrap()
    );

    // With main's layout hook installed, the core asks main to save the window's new layout after the move.
    main.call("size", json!({"wt": true})).await;
    let reorder = tokio::spawn(crate::pool::ipc_reorder_window_tabs(
        Some(main.instance),
        1,
        order(&["c", "a", "b"]),
    ));
    while !reorder.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    assert!(reorder.await.unwrap().unwrap());
    let saved: Vec<&Value> = main
        .asked
        .iter()
        .filter(|(q, _)| q == "onWindowTabsChanged")
        .map(|(_, item)| item)
        .collect();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0]["win"], 1);
    assert_eq!(
        ids(main.call("tabsForWindow", json!({"win": 1})).await),
        ["c", "a", "b"]
    );
    // The other window's tab keeps its slot.
    assert_eq!(
        ids(main.call("tabsForWindow", json!({"win": 2})).await),
        ["x"]
    );
}

#[tokio::test]
async fn a_project_picker_holds_one_entry_and_only_local_changes_write_desktop_defaults() {
    use crate::agentctl::service::{self, desktop::PORT};
    let _lock = crate::ipc::TEST_LOCK.lock().await;
    let mut main = Main::start(opts()).await;
    let id = Some(main.instance);
    main.call(
        "setWindowCwd",
        json!({"win":9,"cwd":"/work","register":true}),
    )
    .await;
    main.acquire("tab", 9, None, true).await;
    let dir = tempfile::tempdir().unwrap();
    let profile = Some(dir.path().to_owned());
    let prefs = dir.path().join("prefs.json");
    let old = main.serve(super::ipc_project_target(id, 9)).await.unwrap();
    assert_eq!(old.cwd, "/work");
    main.call("releaseTab", json!({"tab":"tab"})).await;
    main.acquire("tab", 9, None, true).await;
    assert!(
        !main
            .serve(old.apply(profile.clone(), "/stale".into()))
            .await
    );
    assert!(!prefs.exists());
    assert_eq!(main.asks("restart"), 0);
    // Both set-project and select-project start fresh, even when a Home already exists.
    let (events, _tx, _rx) = crate::server::Events::capture();
    let control = super::selection::tests::bot_control(&events, PORT, dir.path(), "home");
    service::test_register(PORT, control.clone());
    let target = main.serve(super::ipc_project_target(id, 9)).await.unwrap();
    let change = target.apply(profile.clone(), dir.path().display().to_string());
    let refused = main
        .serve(async move { Ok(change.await.unwrap_err()) })
        .await;
    service::test_unregister(PORT);
    control.host.port().close();
    assert_eq!(refused.code, "bot_home_only");
    assert!(!prefs.exists());
    assert_eq!(main.call("windowCwd", json!({"win":9})).await, "/work");
    assert_eq!(main.asks("restart"), 0);
    let current = main.serve(super::ipc_project_target(id, 9)).await.unwrap();
    assert!(
        main.serve(current.apply(profile.clone(), "/next".into()))
            .await
    );
    assert_eq!(main.call("windowCwd", json!({"win":9})).await, "/next");
    let (_, restart) = main.asked.iter().find(|(q, _)| q == "restart").unwrap();
    assert_eq!(restart["tab"], "tab");
    assert_eq!(restart["cwd"], "/next");
    assert!(restart.get("sessionFile").is_none());
    main.call(
        "seed",
        json!({"tabs":[{"tab":"remote","win":10,"device":"peer","status":"ready"}]}),
    )
    .await;
    let peer = main.serve(super::ipc_project_target(id, 10)).await.unwrap();
    assert_eq!(peer.device.as_deref(), Some("peer"));
    assert!(main.serve(peer.apply(profile, "/other".into())).await);
    assert_eq!(
        crate::prefs::get(&prefs.to_string_lossy(), "lastProject").unwrap(),
        Some(json!("/next"))
    );
}

#[tokio::test]
async fn background_page_spawns_keep_the_display_hint_but_cannot_request_worker_rights() {
    let mut main = Main::start(opts()).await;
    let root = tempfile::tempdir().unwrap();
    let backend = json!({"kind":"provider_cli","provider":"codex"});
    let session = "0198a1b2-1111-7000-8000-000000001145";
    let mut backgrounds = Vec::new();
    let handle = json!({"nativeId":session,"backend":backend,"cwd":root.path()});
    let wake = crate::ipc::tabs::opening::wake_payload;
    assert!(wake("wrong-session", Some(handle.clone())).is_none());
    assert_eq!(wake("/s/home.jsonl", None).unwrap()["background"], true);
    for (native, request) in [
        (
            true,
            json!({"background":true, "agentOpened":true,"cwd":root.path()}),
        ),
        (false, wake(session, Some(handle)).unwrap()),
    ] {
        let ctx = crate::ipc::IpcContext {
            caller: serde_json::from_value(json!({"key":"w1","window":1,"nativeWindow":native}))
                .unwrap(),
            user_data: Some(root.path().to_owned()),
        };
        let opened = main
            .serve(IPC_POOL.scope(main.instance, async move {
                Ok(crate::ipc::test_call(&ctx, "tab:spawn", request).await)
            }))
            .await;
        let id = opened["tabId"].as_str().unwrap();
        assert!(main.tab_fact(1, id, "agentOpened").await.is_null());
        backgrounds.push((
            main.tab_fact(1, id, "background").await,
            main.tab_fact(1, id, "active").await,
        ));
    }
    assert_eq!(backgrounds, vec![(json!(true), Value::Null); 2]);
}

#[tokio::test]
async fn background_hosted_view_keeps_its_run_without_taking_the_window() {
    let mut main = Main::start(opts()).await;
    let opened = main
        .call(
            "acquireHostedView",
            json!({"win":1,"tab":"mirror","kind":"agent",
        "status":"running","sessionPath":"thread-on-host","background":true}),
        )
        .await;
    assert_eq!(opened, true);
    assert_eq!(main.tab_fact(1, "mirror", "background").await, true);
    assert!(main.tab_fact(1, "mirror", "active").await.is_null());
    assert!(main.tab_fact(1, "mirror", "agentOpened").await.is_null());
}

#[tokio::test]
async fn background_saved_opens_keep_their_place_off_the_strip_without_worker_rights() {
    let mut main = Main::start(opts()).await;
    main.acquire("mine", 1, Some("/s/mine.jsonl"), false).await;
    let mut backgrounds = Vec::new();
    for (tab, device) in [("home", None), ("join", Some("studio"))] {
        let request = super::PageTab {
            agent_opened: true,
            session_path: Some(format!("thread-{tab}")),
            device: device.map(str::to_owned),
            cwd: Some("/work".into()),
            ..Default::default()
        };
        let opened = main
            .serve(super::spawn_page_tab(Some(main.instance), 1, request))
            .await
            .unwrap();
        let id = opened["tabId"].as_str().unwrap();
        assert!(main.tab_fact(1, id, "agentOpened").await.is_null());
        backgrounds.push(main.tab_fact(1, id, "background").await);
        assert!(main.tab_fact(1, id, "active").await.is_null());
    }
    let saved = main.call("tabLayoutForWindow", json!({"win":1})).await;
    let mut restored = Main::start(opts()).await;
    restored
        .call("restoreLayout", json!({"win":1,"layout":saved}))
        .await;
    let rows = restored.call("tabsForWindow", json!({"win":1})).await;
    assert_eq!(backgrounds, [json!(true), json!(true)]);
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert!(rows[0]["background"].is_null());
    for row in &rows.as_array().unwrap()[1..] {
        assert_eq!(row["background"], true);
        assert!(row["agentOpened"].is_null());
    }
}

#[tokio::test]
async fn background_wakes_start_without_claiming_an_empty_window_even_after_reseed() {
    let mut main = Main::start(opts()).await;
    main.call(
        "acquire",
        json!({"cwd":"/work","win":1,"tab":"home",
        "sessionPath":"thread-a","background":true}),
    )
    .await;
    assert_eq!(main.asks("start"), 1);
    main.call(
        "seed",
        json!({"tabs":[{"tab":"sign-in","win":2,"kind":"chat",
        "status":"ready","background":true}]}),
    )
    .await;
    for (win, tab) in [(1, "home"), (2, "sign-in")] {
        assert!(main.tab_fact(win, tab, "active").await.is_null());
        assert_eq!(main.tab_fact(win, tab, "background").await, true);
        assert!(main.tab_fact(win, tab, "agentOpened").await.is_null());
    }
}

#[tokio::test]
async fn only_fresh_paired_workers_carry_agent_creation_into_the_control_snapshot() {
    let mut main = Main::start(opts()).await;
    main.acquire("parent", 1, None, true).await;
    for (agent_opened, session_path, expected) in [
        (true, None, true),
        (false, None, false),
        (true, Some("existing-thread".to_string()), false),
    ] {
        let request = super::PageTab {
            device: Some("peer".into()),
            cwd: Some(r"C:\Users\admin\스풋게임즈".into()),
            worker_route: expected.then(|| json!({"role":"worker","slot":3})),
            agent_opened,
            session_path,
            ..Default::default()
        };
        let opened = main
            .serve(super::spawn_page_tab(Some(main.instance), 1, request))
            .await
            .unwrap();
        let tab = opened["tabId"].as_str().unwrap();
        assert_eq!(main.tab_fact(1, tab, "agentOpened").await == true, expected);
        let (_, launch) = main
            .asked
            .iter()
            .rev()
            .find(|(q, item)| q == "spawn" && item["tab"] == tab)
            .unwrap();
        assert_eq!(launch["cwd"], r"C:\Users\admin\스풋게임즈");
        assert_eq!(
            launch["restoredAccount"]["workerRoute"],
            json!(expected.then(|| json!({"role":"worker","slot":3})))
        );
    }
}

#[tokio::test]
async fn peer_conversation_reopens_once_even_when_two_windows_request_it_together() {
    let mut main = Main::start(opts()).await;
    for win in [1, -2] {
        main.acquire(&format!("old-{win}"), win, None, true).await;
    }
    let instance = Some(main.instance);
    let open = move |win| {
        super::spawn_page_tab(
            instance,
            win,
            super::PageTab {
                session_path: Some("thread_1".into()),
                device: Some("peer".into()),
                cwd: Some("/host/work".into()),
                role: Some("review".into()),
                placeholder: true,
                ..Default::default()
            },
        )
    };
    let (a, b) = main
        .serve(async move {
            let (a, b) = tokio::try_join!(open(1), open(-2))?;
            Ok((a.unwrap(), b.unwrap()))
        })
        .await;
    assert!(a["tabId"].is_string());
    assert_eq!(a["tabId"], b["tabId"]);
    assert_ne!(a["attached"] == true, b["attached"] == true);
    let launches: Vec<_> = main
        .asked
        .iter()
        .filter(|(q, call)| q == "spawn" && call["device"] == "peer")
        .collect();
    assert_eq!(launches.len(), 1);
    let payload = &launches[0].1;
    assert_eq!(payload["sessionPath"], "thread_1");
    assert_eq!(payload["fresh"], false);
    assert_eq!(payload["placeholder"], false);
    assert_eq!(payload["restoredAccount"]["role"], "review");
}

/// The page shows a picked session from the click on, under an id of its own (#1009). Taken as it is, nothing on screen
/// is drawn anew; an id no tab may have, or one another tab has, gets a fresh one.
#[tokio::test]
async fn a_page_opens_a_tab_under_the_id_it_already_shows() {
    let mut main = Main::start(opts()).await;
    main.acquire("old", 1, None, true).await;
    let instance = Some(main.instance);
    let picked = "0a1b2c3d4e5f6071";
    let open = move |path: &str, tab: &str| {
        super::spawn_page_tab(
            instance,
            1,
            super::PageTab {
                tab: Some(tab.into()),
                session_path: Some(path.into()),
                device: Some("peer".into()),
                cwd: Some("/host/work".into()),
                ..Default::default()
            },
        )
    };
    let first = main.serve(open("thread_1", picked)).await.unwrap();
    assert_eq!(first["tabId"], picked);
    for (path, id) in [
        ("thread_2", picked),
        ("thread_3", "../../etc/passwd"),
        ("thread_4", "0A1B2C3D4E5F6071"),
    ] {
        let next = main.serve(open(path, id)).await.unwrap();
        assert!(next["tabId"].is_string());
        assert_ne!(next["tabId"], id);
    }
    // The session of a held tab answers with that tab, whatever id the page picked for it.
    let again = main
        .serve(open("thread_1", "ffffffffffffffff"))
        .await
        .unwrap();
    assert_ne!(again["tabId"], "ffffffffffffffff");
}

#[tokio::test]
async fn hidden_window_suspends_only_its_stream_and_rejoins_with_a_whole_update() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.acquire("b", 1, None, false).await;
    main.call("attachViewer", json!({"win":2, "tab":"a"})).await;
    let id = Some(main.instance);
    let visibility = |visible| WindowVisibility { win: 1, visible }.apply(id);
    let batch = |text: &str| {
        json!([
            {"type":"message_update","message":{"role":"assistant","timestamp":1,"content":[{"type":"text","text":text}]},
                "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"."}},
            {"type":"tool_execution_update","toolName":"bash","toolCallId":"c",
                "partialResult":{"content":[{"type":"text","text":text}]}}
        ])
    };
    let text = "x".repeat(1024);
    main.feed_events("a", batch(&text)).await;
    assert_eq!(main.serve(visibility(false)).await, "hidden");
    // A background split change must not silently reattach either pane.
    main.call(
        "setTabView",
        json!({"win":1,"focused":"a","visible":["a","b"]}),
    )
    .await;
    main.items.clear();
    main.feed_events("a", batch(&format!("{text}."))).await;
    main.feed_events("b", batch("private")).await;
    let sends = main.sends("EVENTS_BATCH");
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].0, [2]);
    for (key, frame, background) in [
        ("BTW_FRAME", json!({"type":"btw_delta","delta":"."}), false),
        ("BTW_FRAME", json!({"type":"btw_record"}), true),
        ("LIVE_FRAME", json!({"type":"live_levels"}), false),
        (
            "LIVE_FRAME",
            json!({"type":"live_transcript","final":false}),
            false,
        ),
        (
            "LIVE_FRAME",
            json!({"type":"live_transcript","final":true}),
            true,
        ),
        ("LIVE_FRAME", json!({"type":"live_end"}), true),
    ] {
        main.feed("a", "pageForward", json!({"key":key,"payload":frame}))
            .await;
        let (wins, _) = main.sends(key).pop().unwrap();
        assert!(wins.contains(&2));
        assert_eq!(wins.contains(&1), background);
    }
    main.feed_events("b", json!([{"type":"agent_start"}])).await;
    assert!(!main.sends("TAB_STATUS").is_empty());
    main.feed_events("b", json!([{"type":"notice","message":"notice"},
        {"type":"agent_end","messages":[{"role":"assistant","content":"private","stopReason":"error","errorMessage":"failed"}]}])).await;
    let (wins, data) = main.sends("EVENTS_BATCH").pop().unwrap();
    assert_eq!(wins, [1]);
    assert_eq!(data["payload"][0]["type"], "notice");
    assert_eq!(
        data["payload"][1],
        json!({"type":"agent_end","messages":[{"role":"assistant","content":"private","stopReason":"error","errorMessage":"failed"}]})
    );
    main.feed_question("a", "ask").await;
    assert!(
        main.sends("EXTENSION_UI")
            .iter()
            .any(|(wins, _)| wins.contains(&1))
    );
    assert_eq!(main.serve(visibility(true)).await, "restored");
    assert_eq!(main.serve(visibility(true)).await, "visible");
    let tabs = main.call("tabsForWindow", json!({"win":1})).await;
    assert_eq!(tabs[0]["active"], true);
    assert_eq!(tabs[1]["visible"], true);
    main.items.clear();
    let current = format!("{text}..");
    main.feed_events("a", batch(&current)).await;
    let sends = main.sends("EVENTS_BATCH");
    let payload = &sends.iter().find(|(wins, _)| wins.contains(&1)).unwrap().1["payload"];
    assert_eq!(payload[0]["message"]["content"][0]["text"], current);
    assert_eq!(payload[1]["partialResult"]["content"][0]["text"], current);
}

#[tokio::test]
async fn hidden_window_rejoins_a_delta_only_reply_before_the_next_token() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.call("attachViewer", json!({"win":2,"tab":"a"})).await;
    let id = Some(main.instance);
    let visibility = |visible| WindowVisibility { win: 1, visible }.apply(id);
    let delta = |token: &str| {
        json!([
            {"type":"message_update","messageId":"step-2","message":{"role":"assistant","timestamp":10},
             "assistantMessageEvent":{"type":"thinking_delta","contentIndex":0,"delta":token.to_lowercase()}},
            {"type":"message_update","messageId":"step-2","message":{"role":"assistant","timestamp":10},
             "assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":token}}
        ])
    };
    main.feed_events(
        "a",
        json!([{"type":"message_start","messageId":"step-2",
        "message":{"role":"assistant","timestamp":10,"entryId":"entry","content":[]}}]),
    )
    .await;
    main.items.clear();
    main.feed_events("a", delta("A")).await;
    assert_eq!(main.serve(visibility(false)).await, "hidden");
    main.feed_events("a", delta("B")).await;
    assert_eq!(main.sends("EVENTS_BATCH").last().unwrap().0, [2]);
    assert_eq!(main.serve(visibility(true)).await, "restored");
    // No new frame is needed to restore a stalled generation.
    let (wins, snapshot) = main.sends("EVENTS_BATCH").pop().unwrap();
    assert_eq!(wins, [1]);
    let update = &snapshot["payload"][0];
    assert_eq!(update["messageId"], "step-2");
    assert_eq!(update["message"]["entryId"], "entry");
    assert_eq!(update["message"]["content"][0]["thinking"], "ab");
    assert_eq!(update["message"]["content"][1]["text"], "AB");
    assert_eq!(main.serve(visibility(true)).await, "visible");
    main.feed_events("a", delta("C")).await;
    for win in [1, 2] {
        let mut text = String::new();
        for (wins, batch) in main.sends("EVENTS_BATCH") {
            if wins.contains(&win) {
                for event in batch["payload"].as_array().unwrap() {
                    let update = &event["assistantMessageEvent"];
                    if let Some(full) = event["message"]["content"][1]["text"].as_str() {
                        text = full.to_owned();
                    } else if update["type"] == "text_delta" {
                        text.push_str(update["delta"].as_str().unwrap());
                    }
                }
            }
        }
        assert_eq!(text, "ABC");
    }
    main.serve(visibility(false)).await;
    main.feed_events(
        "a",
        json!([{"type":"message_end","messageId":"step-2",
        "message":{"role":"assistant","timestamp":10}}]),
    )
    .await;
    main.items.clear();
    main.serve(visibility(true)).await;
    assert!(main.sends("EVENTS_BATCH").is_empty());
}

#[tokio::test]
async fn hidden_window_rejoins_thinking_that_closed_as_narration() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.call("attachViewer", json!({"win":2,"tab":"a"})).await;
    let id = Some(main.instance);
    let visibility = |visible| WindowVisibility { win: 1, visible }.apply(id);
    let update = |event: Value| {
        json!([{"type":"message_update","messageId":"step",
        "message":{"role":"assistant","timestamp":10},"assistantMessageEvent":event}])
    };
    main.feed_events(
        "a",
        update(json!({"type":"thinking_delta","contentIndex":0,"delta":"AB"})),
    )
    .await;
    main.serve(visibility(false)).await;
    let narration = json!({"type":"thinking","thinking":"AB","narration":true});
    main.feed_events(
        "a",
        update(json!({"type":"thinking_end","contentIndex":0,
        "partial":{"content":[narration]}})),
    )
    .await;
    assert_eq!(main.sends("EVENTS_BATCH").last().unwrap().0, [2]);
    main.serve(visibility(true)).await;
    let (wins, snapshot) = main.sends("EVENTS_BATCH").pop().unwrap();
    assert_eq!(wins, [1]);
    assert_eq!(snapshot["payload"][0]["message"]["content"][0], narration);
}

#[tokio::test]
async fn hidden_window_never_replays_an_earlier_process_on_the_same_lane() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    let id = Some(main.instance);
    let lane = format!("restart-{}", main.instance);
    main.feed("a", "lane", json!(lane)).await;
    let visibility = |visible| WindowVisibility { win: 1, visible }.apply(id);
    for name in ["sidecar.spawned", "sidecar.exited"] {
        main.serve(visibility(false)).await;
        main.feed_events(
            "a",
            json!([{"type":"message_update","message":{"role":"assistant","timestamp":10},
            "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"interrupted"}}]),
        )
        .await;
        main.feed(
            "a",
            "pageForward",
            json!({"key":"BTW_FRAME","payload":{"type":"btw_record",
            "record":{"id":"q","status":"running","answer":"interrupted"}}}),
        )
        .await;
        let lane = lane.clone();
        crate::hub::post(move || {
            let (events, _keep, _frames) = crate::server::Events::capture();
            super::page::lane_event(&lane, name, json!({}), None, false, &events);
        });
        main.items.clear();
        main.serve(visibility(true)).await;
        assert!(main.sends("EVENTS_BATCH").is_empty(), "{name}");
        assert!(main.sends("BTW_FRAME").is_empty(), "{name}");
    }
}

#[tokio::test]
async fn hidden_window_rejoins_the_running_btw_follow_up_in_order() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    main.call("attachViewer", json!({"win":2,"tab":"a"})).await;
    let id = Some(main.instance);
    let visibility = |visible| WindowVisibility { win: 1, visible }.apply(id);
    let frame = |payload: Value| json!({"key":"BTW_FRAME","payload":payload});
    let record = |status: &str, answer: &str| {
        frame(json!({"type":"btw_record","record":{
        "id":"q","status":"complete","answer":"original","followUps":[{"answer":answer,"status":status}]}}))
    };
    let delta = |text: &str| frame(json!({"type":"btw_delta","recordId":"q","delta":text}));
    main.feed("a", "pageForward", record("running", "")).await;
    main.feed("a", "pageForward", delta("A")).await;
    main.serve(visibility(false)).await;
    main.feed("a", "pageForward", delta("B")).await;
    assert_eq!(main.sends("BTW_FRAME").last().unwrap().0, [2]);
    main.serve(visibility(true)).await;
    let (wins, restored) = main.sends("BTW_FRAME").pop().unwrap();
    assert_eq!(wins, [1]);
    assert_eq!(restored["payload"], record("running", "AB")["payload"]);
    main.feed("a", "pageForward", delta("C")).await;
    for win in [1, 2] {
        let mut answer = String::new();
        for (wins, frame) in main.sends("BTW_FRAME") {
            if wins.contains(&win) {
                let payload = &frame["payload"];
                if let Some(delta) = payload["delta"].as_str() {
                    answer.push_str(delta);
                } else {
                    answer = payload["record"]["followUps"][0]["answer"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                }
            }
        }
        assert_eq!(answer, "ABC");
    }
    main.serve(visibility(false)).await;
    main.feed("a", "pageForward", record("complete", "ABC"))
        .await;
    main.items.clear();
    main.serve(visibility(true)).await;
    assert!(main.sends("BTW_FRAME").is_empty());

    // If the initial record only reached the command caller, release just the missed bytes.
    main.feed("a", "pageForward", delta("A")).await;
    main.serve(visibility(false)).await;
    main.feed("a", "pageForward", delta("B")).await;
    main.feed("a", "pageForward", delta("C")).await;
    main.items.clear();
    main.serve(visibility(true)).await;
    let suffix = main.sends("BTW_FRAME");
    assert_eq!(suffix.len(), 1);
    assert_eq!(suffix[0].0, [1]);
    assert_eq!(suffix[0].1["payload"], delta("BC")["payload"]);
}

#[tokio::test]
async fn hidden_window_receives_desktop_handoffs_and_the_final_messages_for_speech() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    let id = Some(main.instance);
    let visibility = |visible| crate::ipc::tabs::WindowVisibility { win: 1, visible }.apply(id);
    main.serve(visibility(false)).await;
    main.items.clear();
    for holder in [json!({"tabId":"b","lease":2}), Value::Null] {
        let change = json!({"type":"desktop_slot_update","state":{"holder":holder,"queue":[]}});
        main.feed_events("a", json!([change])).await;
        let (wins, update) = main
            .sends("EVENTS_BATCH")
            .pop()
            .expect("desktop slot changed");
        assert_eq!(wins, [1]);
        assert_eq!(update["payload"][0], change);
    }
    let end = json!({"type":"agent_end","isTerminal":true,"messages":[
        {"role":"assistant","entryId":"m","content":[{"type":"text","text":"done"}]}]});
    main.feed_events("a", json!([end])).await;
    main.serve(visibility(true)).await;
    let sent = main.sends("EVENTS_BATCH");
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].1["payload"], json!([end]));
}

#[tokio::test]
async fn hidden_window_registration_fails_before_the_window_exists() {
    let main = Main::start(opts()).await;
    let visibility = crate::ipc::tabs::WindowVisibility {
        win: 1,
        visible: false,
    };
    let result = visibility.apply(Some(main.instance)).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn hidden_window_does_not_rewire_when_a_previous_start_finishes() {
    let mut main = Main::start(opts()).await;
    let (request, start) = main.hold_acquire("slow", "start").await;
    let visibility = crate::ipc::tabs::WindowVisibility {
        win: 1,
        visible: false,
    };
    assert_eq!(
        main.serve(visibility.apply(Some(main.instance))).await,
        "hidden"
    );
    main.reply_ask(&start, default_answer("start", &start))
        .await;
    let frame = main.reply_to(request, |_| false).await.unwrap();
    assert_eq!(frame["result"]["ok"], true);
    assert!(!main.items.iter().any(|item| item["k"] == "shown"));
    assert_eq!(main.owner("/s/original", None).await["tabId"], "slow");
}

#[tokio::test]
async fn hidden_window_uses_native_visibility_and_minimization_but_never_focus_alone() {
    use crate::ipc::tabs::WindowVisibility;
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    for (visible, minimized, expected) in [
        (true, false, "visible"),
        (false, false, "hidden"),
        (true, true, "hidden"),
        (true, false, "restored"),
    ] {
        main.answer = Box::new(move |q, item| {
            if q == "window" && item["view"] == true {
                json!({"visible":visible,"minimized":minimized,"focused":false})
            } else {
                default_answer(q, item)
            }
        });
        let request = WindowVisibility {
            win: 1,
            visible: true,
        };
        assert_eq!(
            main.serve(request.apply(Some(main.instance))).await,
            expected
        );
    }
}

#[tokio::test]
async fn the_pool_marks_foreground_panes_once_and_ignores_delegated_or_minimized_views() {
    for (win, visibility, observe, seen) in [
        (1, json!({"focused":true,"minimized":false}), true, true),
        (1, json!({"focused":true,"minimized":false}), false, false),
        (1, json!({"focused":true,"minimized":true}), true, false),
        (1, json!({"focused":false,"minimized":false}), true, false),
        (-1, json!({"visible":true}), true, true),
        (-1, json!({"visible":false}), true, false),
    ] {
        let mut main = Main::start(opts()).await;
        for tab in ["a", "b", "hidden"] {
            main.acquire(tab, win, None, true).await;
        }
        main.answer = Box::new(move |q, item| {
            if q == "window" && item["view"] == true {
                visibility.clone()
            } else {
                default_answer(q, item)
            }
        });
        let view = super::ipc_set_tab_view(
            Some(main.instance),
            win,
            "a".into(),
            vec!["a".into(), "b".into(), "a".into()],
            Value::Null,
            None,
            observe,
        );
        assert!(main.serve(view).await);
        let expected = if seen { json!(["a", "b"]) } else { json!([]) };
        assert_eq!(main.call("seenSinceRun", json!({})).await, expected);
        let banners: Vec<_> = main
            .items
            .iter()
            .filter(|item| item["k"] == "pageSeen")
            .collect();
        assert_eq!(banners.len(), usize::from(seen));
        if seen {
            assert_eq!(banners[0]["tabs"], expected);
        }
    }
}

#[tokio::test]
async fn account_admission_checks_the_callers_tab_and_rechecks_a_question_before_switching() {
    let mut main = Main::start(opts()).await;
    main.acquire("held", 1, None, true).await;
    let id = Some(main.instance);
    let admission = |win| super::ipc_selection_refusal(id, win, "held".to_owned());
    assert_eq!(main.serve(admission(2)).await, Some("tab_not_found"));
    assert_eq!(main.serve(admission(1)).await, None);
    assert_eq!(
        main.call("selectionBusy", json!({"tab":"held"})).await,
        false
    );
    main.feed_question("held", "q").await;
    assert_eq!(main.serve(admission(1)).await, Some("busy"));
    assert_eq!(
        main.call("selectionBusy", json!({"tab":"held"})).await,
        true
    );
    main.call(
        "seed",
        json!({"tabs":[{"tab":"remote","win":3,"device":"peer","status":"ready"}]}),
    )
    .await;
    let codex = serde_json::from_value(json!({"kind":"provider_cli","provider":"codex"})).unwrap();
    assert_eq!(
        main.serve(super::ipc_backend_plan(id, 3, "remote".into(), codex))
            .await,
        Some(false)
    );
}

#[tokio::test]
async fn background_join_refused_by_a_host_never_redirects_either_window() {
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs":[
            {"tab":"other","win":2,"device":"host","sessionFile":"thread-b"},
            {"tab":"mine","win":1,"sessionFile":"thread-a"},
            {"tab":"join","win":1,"device":"host","sessionFile":"alias","background":true}
        ]}),
    )
    .await;
    main.feed("join", "shownElsewhere", json!({"rtab":"other"}))
        .await;
    let changes = main.sends("TAB_LIST_CHANGED");
    assert!(
        changes
            .iter()
            .any(|(wins, data)| wins == &[1] && data["closed"] == json!(["join"]))
    );
    assert!(
        changes.iter().all(|(_, data)| data["shown"].is_null()),
        "{changes:?}"
    );
    assert_eq!(main.tab_fact(1, "mine", "active").await, true);
}

#[tokio::test]
async fn a_phone_follows_its_computers_remote_tab_without_changing_the_desktops_focus() {
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(|q, item| match q {
        "selfDevice" => json!("this-computer"),
        _ => default_answer(q, item),
    });
    main.call(
        "seed",
        json!({"tabs":[
            {"tab":"desktop","win":1,"device":"host","sessionFile":"native-id"},
            {"tab":"phone","win":-7,"device":"host","sessionFile":"journal-ref"},
            {"tab":"elsewhere","win":2,"device":"other","sessionFile":"journal-ref"}
        ]}),
    )
    .await;
    main.feed(
        "phone",
        "shownElsewhere",
        json!({"device":"this-computer","rtab":"desktop","name":""}),
    )
    .await;
    let changes = main.sends("TAB_LIST_CHANGED");
    let redirects: Vec<_> = changes
        .iter()
        .filter(|(_, data)| data["shown"].is_object())
        .collect();
    assert_eq!(redirects.len(), 1);
    let (wins, data) = redirects[0];
    assert_eq!(wins, &[-7]);
    assert_eq!(data["closed"], json!(["phone"]));
    // The view came with a plain list before: the redirect says itself that it made it.
    let first = changes
        .iter()
        .find(|(wins, data)| wins == &[-7] && data["tabs"][0]["tabId"] == "desktop");
    assert!(first.unwrap().1["shown"].is_null());
    assert_eq!(data["shown"], json!({"tabId":"desktop","joined":true}));
    assert_eq!(data["tabs"][0]["tabId"], "desktop");
    assert_eq!(data["tabs"][0]["shared"], true);
    assert_eq!(main.owner("native-id", Some("host")).await["winId"], 1);
    assert_eq!(main.asks("spawn"), 0);

    // A second refused open leads to the view the phone has by now: that one is not this open's to end.
    main.call(
        "seed",
        json!({"tabs":[{"tab":"again","win":-7,"device":"host","sessionFile":"other-ref"}]}),
    )
    .await;
    main.feed(
        "again",
        "shownElsewhere",
        json!({"device":"this-computer","rtab":"desktop","name":""}),
    )
    .await;
    let (_, data) = main.sends("TAB_LIST_CHANGED").pop().unwrap();
    assert_eq!(data["closed"], json!(["again"]));
    assert_eq!(data["shown"], json!({"tabId":"desktop"}));
}

#[tokio::test]
async fn an_old_hosts_unnamed_refusal_carries_the_file_for_a_manual_retry() {
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs":[
            {"tab":"phone","win":-7,"kind":"chat","device":"host","sessionFile":"native-id"}
        ]}),
    )
    .await;
    main.feed("phone", "shownElsewhere", Value::Null).await;
    let (wins, data) = main.sends("TAB_LIST_CHANGED").pop().unwrap();
    assert_eq!(wins, [-7]);
    assert_eq!(data["closed"], json!(["phone"]));
    assert_eq!(
        data["shown"],
        json!({"host":"host","sessionPath":"native-id","kind":"chat"})
    );
    assert_eq!(main.asks("spawn"), 0);
}

/// Round after round of sessions opened, shown and closed leaves the pool holding what the first round left.
#[tokio::test]
async fn sessions_opened_switched_and_closed_leave_nothing_in_the_pool() {
    let mut main = Main::start(opts()).await;
    main.acquire("stays", 1, None, true).await;
    let instance = main.instance;
    for round in 0..5 {
        let tabs: Vec<_> = (0..40).map(|at| format!("t-{round}-{at}")).collect();
        for tab in &tabs {
            main.acquire(tab, 1, Some(&format!("/s/{tab}.jsonl")), true)
                .await;
        }
        for tab in &tabs {
            let shown = super::ipc_set_tab_view(
                Some(instance),
                1,
                tab.clone(),
                vec![tab.clone()],
                Value::Null,
                None,
                true,
            );
            assert!(main.serve(shown).await);
            main.feed(
                tab,
                "session",
                json!({"sessionId": tab, "sessionFile": format!("/s/{tab}.jsonl")}),
            )
            .await;
        }
        for tab in &tabs {
            assert!(main.release_if_idle(tab).await);
        }
        let held = main
            .serve(super::on_pool(Some(instance), |ctx| {
                Box::pin(async move {
                    ctx.unwrap().with(|pool| {
                        [
                            pool.entries.len(),
                            pool.detached.len(),
                            pool.session_owners.len(),
                            pool.request_owners.len(),
                            pool.request_bodies.len(),
                            pool.answered.len(),
                            pool.claims.len(),
                            pool.routed.len(),
                            pool.stop_waits.len(),
                            pool.active_by_window.len(),
                            pool.visible_by_window.len(),
                            pool.remembered_by_window.len(),
                        ]
                    })
                })
            }))
            .await;
        assert_eq!(held[..9], [1, 0, 0, 0, 0, 0, 0, 0, 0], "round {round}");
        assert!(held[9..].iter().all(|windows| *windows <= 1), "{held:?}");
    }
}

#[tokio::test]
async fn a_paired_window_can_spawn_in_an_explicit_host_worktree_without_a_desktop_cwd() {
    let mut main = Main::start(opts()).await;
    main.acquire("previous", -7, None, true).await;
    let worktree = json!({"path":"/host/feature","branch":"feature"});
    let request = super::PageTab {
        device: Some("peer".into()),
        cwd: Some("/host/feature".into()),
        worktree: Some(worktree.clone()),
        task: Some("review".into()),
        ..Default::default()
    };
    let opened = main
        .serve(super::spawn_page_tab(Some(main.instance), -7, request))
        .await
        .unwrap();
    let (_, spawn) = main
        .asked
        .iter()
        .find(|(q, args)| q == "spawn" && args["tab"] == opened["tabId"])
        .unwrap();
    assert_eq!(spawn["device"], "peer");
    assert_eq!(spawn["worktree"], worktree);
    assert_eq!(spawn["cwd"], "/host/feature");
    assert_eq!(spawn["fresh"], true);
}

#[tokio::test]
async fn startup_sign_in_spawns_only_the_isolated_account_without_rotation() {
    let profile = tempfile::tempdir().unwrap();
    let registry = crate::accounts::registry_for_dir(profile.path());
    let account = registry
        .add_omp(crate::accounts::AddOmpRequest {
            label: "OMP".into(),
            mode: crate::accounts::OmpAddMode::Isolated,
        })
        .account
        .unwrap();
    let mut main = Main::start(json!({"accountsDir": profile.path()})).await;
    main.call(
        "setWindowCwd",
        json!({"win":9,"cwd":"/work","register":true}),
    )
    .await;
    let request = super::PageTab {
        chat: true,
        background: true,
        chat_home: Some("/work".into()),
        omp_sign_in: Some(account.id.clone()),
        ..Default::default()
    };
    let opened = main
        .serve(super::spawn_page_tab(Some(main.instance), 9, request))
        .await
        .unwrap();
    assert!(opened["tabId"].is_string());
    let mut launches = main
        .asked
        .iter()
        .filter(|(q, _)| q == "spawn" || q == "switchBackend");
    let (_, spawn) = launches.next().unwrap();
    assert_eq!(spawn["backend"], json!({"kind":"omp"}));
    let binding = &spawn["restoredAccount"];
    assert_eq!(binding["accountId"], account.id);
    assert_eq!(binding["model"], account.cached_models[0].id);
    assert_eq!(
        binding["subProvider"],
        json!(account.cached_models[0].sub_provider)
    );
    assert_eq!(binding["spawnRotation"], "already_selected");
    assert!(launches.next().is_none());
}

#[tokio::test]
async fn fresh_tabs_pass_each_requested_backend_to_the_reserved_entry_and_reopens_find_its_owner() {
    let mut main = Main::start(opts()).await;
    let id = Some(main.instance);
    main.call(
        "setWindowCwd",
        json!({"win":9,"cwd":"/work","register":true}),
    )
    .await;
    for backend in [
        json!({"kind":"provider_cli","provider":"claude_code"}),
        json!({"kind":"provider_cli","provider":"codex"}),
        json!({"kind":"provider_cli","provider":"antigravity"}),
        json!({"kind":"direct_api","provider":"anthropic"}),
    ] {
        let opened = main
            .serve(super::spawn_page_tab(
                id,
                9,
                super::PageTab {
                    cwd: Some("/work".into()),
                    backend: Some(serde_json::from_value(backend.clone()).unwrap()),
                    ..Default::default()
                },
            ))
            .await
            .unwrap();
        let tab = opened["tabId"].as_str().unwrap();
        let (_, spawn) = main
            .asked
            .iter()
            .find(|(q, arg)| q == "spawn" && arg["tab"] == tab)
            .unwrap();
        assert_eq!(spawn["backend"], backend);
        assert_eq!(spawn["fresh"], true);
        assert_eq!(spawn["cwd"], "/work");
        main.feed(
            tab,
            "session",
            json!({"sessionId":"s","sessionFile":"/s/test.jsonl"}),
        )
        .await;
        assert_eq!(
            main.serve(super::reopen_held_file(
                id,
                9,
                "/s/test.jsonl".into(),
                None,
                false,
                true
            ))
            .await,
            Some(json!({"tabId":null,"ownerTabId":tab,"ownerWinId":9,"refusal":"owned"}))
        );
        assert_eq!(
            main.serve(super::reopen_held_file(
                id,
                9,
                "/s/test.jsonl".into(),
                Some("peer".into()),
                false,
                true,
            ))
            .await,
            None
        );
    }
}

#[tokio::test]
async fn tab_set_view_and_session_owner_are_answered_by_the_core_pool() {
    let mut main = Main::start(opts()).await;
    for (tab, win, session) in [("a", 1, Some("/s/a.jsonl")), ("b", 1, None), ("x", 2, None)] {
        main.acquire(tab, win, session, true).await;
    }
    let instance = main.instance;
    let view = move |focused: &str, visible: &[&str]| {
        crate::pool::ipc_set_tab_view(
            Some(instance),
            1,
            focused.to_string(),
            visible.iter().map(|id| (*id).to_string()).collect(),
            Value::Null,
            None,
            true,
        )
    };
    // Another window's tab, a focus outside the visible list, or nothing visible: refused, the window's focus kept.
    for (focused, visible) in [("x", &["x"][..]), ("a", &["b"]), ("a", &[])] {
        let refused = tokio::spawn(view(focused, visible));
        while !refused.is_finished() {
            main.request("hub.sync", json!({})).await;
            tokio::task::yield_now().await;
        }
        assert!(!refused.await.unwrap().unwrap(), "{focused} {visible:?}");
    }
    let before = main.call("activeTabForWindow", json!({"win": 1})).await;
    assert_ne!(before, "b");
    let shown = tokio::spawn(view("b", &["b", "a"]));
    while !shown.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    assert!(shown.await.unwrap().unwrap());
    // The same focus main's `activeTabForWindow` reads.
    assert_eq!(
        main.call("activeTabForWindow", json!({"win": 1})).await,
        "b"
    );
    // A pool main never opened shows nothing.
    assert!(
        !crate::pool::ipc_set_tab_view(
            Some(u64::MAX),
            1,
            "a".into(),
            vec!["a".into()],
            Value::Null,
            None,
            true,
        )
        .await
        .unwrap()
    );

    // The file's owner is what main's `sessionOwner` reads; another device's same path is another file.
    let owner = crate::pool::ipc_session_owner(Some(main.instance), "/s/a.jsonl".into(), None)
        .await
        .unwrap();
    assert_eq!(owner, json!({"tabId": "a", "winId": 1}));
    assert_eq!(
        owner,
        main.call("sessionOwner", json!({"path": "/s/a.jsonl"}))
            .await
    );
    for (path, device) in [("/s/a.jsonl", Some("host")), ("/s/none.jsonl", None)] {
        assert_eq!(
            crate::pool::ipc_session_owner(
                Some(main.instance),
                path.into(),
                device.map(str::to_owned)
            )
            .await
            .unwrap(),
            Value::Null
        );
    }
    assert_eq!(
        crate::pool::ipc_session_owner(Some(u64::MAX), "/s/a.jsonl".into(), None)
            .await
            .unwrap(),
        Value::Null
    );
}

#[tokio::test]
async fn a_remote_session_report_moves_only_that_devices_ownership() {
    let mut main = Main::start(opts()).await;
    let path = "/s/a.jsonl";
    let next = "/s/b.jsonl";
    let host = "host-b";
    let local = json!({"tabId": "local", "winId": 1});
    let remote = json!({"tabId": "remote", "winId": 1});
    main.acquire("local", 1, Some(path), false).await;
    main.call(
        "acquire",
        json!({"cwd": "/remote", "win": 1, "tab": "remote", "kind": "agent", "sessionPath": path, "device": host}),
    )
    .await;
    assert_eq!(main.owner(path, None).await, local);
    assert_eq!(main.owner(path, Some(host)).await, remote);
    assert_eq!(main.owner(path, Some("host-c")).await, Value::Null);
    assert_eq!(
        super::ipc_held_sessions(Some(main.instance)).await.unwrap(),
        json!([path])
    );
    for tab in ["local", "remote"] {
        assert_eq!(main.foreign_owner(Some(tab), path).await, Value::Null);
    }
    main.feed(
        "remote",
        "session",
        json!({"sessionId": "r2", "sessionFile": next}),
    )
    .await;
    assert_eq!(main.owner(path, Some(host)).await, Value::Null);
    assert_eq!(main.owner(next, None).await, Value::Null);
    assert_eq!(main.owner(next, Some(host)).await, remote);
    assert_eq!(
        main.call("releaseTab", json!({"tab": "remote"})).await,
        true
    );
    assert_eq!(main.owner(next, Some(host)).await, Value::Null);
    assert_eq!(main.owner(path, None).await, local);
}

#[tokio::test]
async fn tab_and_summary_reads_keep_source_order_and_request_only_external_facts() {
    let mut main = Main::start(opts()).await;
    main.call(
        "seed",
        json!({"tabs":[
            {"win":1,"tab":"a","cwd":"/local"},
            {"win":2,"tab":"outside","device":"peer"},
            {"win":1,"tab":"b","device":"peer"}
        ]}),
    )
    .await;
    main.answer = Box::new(|q, item| match q {
        "facts" => {
            assert_eq!(item["tabs"], json!(["b"]));
            json!({"b":{"cwd":"/remote","shared":true}})
        }
        _ => default_answer(q, item),
    });
    let rows = main.call("tabsForWindow", json!({"win":1})).await;
    assert_eq!(rows[0]["cwd"], "/local");
    assert!(rows[0].get("shared").is_none());
    assert_eq!(rows[1]["cwd"], "/remote");
    assert_eq!(rows[1]["shared"], true);
    let summaries = main
        .call(
            "summaryFactsAll",
            json!({"sources":[
                {"tab":"b","ask":"input"},{"tab":"missing"},{"tab":"a","ask":"approval"},{"tab":"a"}
            ]}),
        )
        .await;
    assert_eq!(summaries[0]["cwd"], "/remote");
    assert_eq!(summaries[0]["ask"], "input");
    assert!(summaries[1].is_null());
    assert_eq!(summaries[2]["cwd"], "/local");
    assert_eq!(summaries[2]["ask"], "approval");
    assert_eq!(summaries[3]["cwd"], "/local");
    assert!(summaries[3].get("ask").is_none());
}

/// Run with `cargo test -p momo-core --lib ipc_latency -- --ignored --nocapture`.
/// Measures the hub round trip and JSON encoding, excluding renderer and network time.
#[tokio::test]
#[ignore = "opt-in latency measurement"]
async fn ipc_latency_tabs_and_sidebar() {
    use std::time::Instant;
    let mut main = Main::start(opts()).await;
    let tabs: Vec<_> = (0..1000)
        .map(|id| json!({"tab":format!("tab-{id}"),"win":1,"status":"asleep","cwd":"/work"}))
        .collect();
    main.call("seed", json!({"tabs":tabs})).await;
    let sources: Vec<_> = (0..1000).map(|id| (format!("tab-{id}"), None)).collect();
    let before = main.asks("facts");
    for method in ["tab:get-all", "summaryFactsAll"] {
        let mut samples = Vec::new();
        for _ in 0..100 {
            let sources = sources.clone();
            let start = Instant::now();
            let rows = if method == "tab:get-all" {
                super::ipc_tabs_for_window(Some(main.instance), 1)
                    .await
                    .unwrap()
            } else {
                super::on_pool(Some(main.instance), move |ctx| {
                    Box::pin(async move { ctx.unwrap().summary_facts_all(&sources).await.unwrap() })
                })
                .await
                .unwrap()
            };
            std::hint::black_box(serde_json::to_vec(&rows).unwrap());
            samples.push(start.elapsed());
            assert_eq!(rows.as_array().unwrap().len(), 1000);
            assert_eq!(rows[999]["tabId"], "tab-999");
        }
        samples.sort_unstable();
        eprintln!("{method} p95={:?} p99={:?}", samples[94], samples[98]);
        assert!(samples[94] <= std::time::Duration::from_millis(50));
        assert!(samples[98] <= std::time::Duration::from_millis(100));
    }
    assert_eq!(main.asks("facts"), before);
}

#[tokio::test]
async fn tab_get_all_reads_the_window_tabs_with_their_bot_chat_from_the_core() {
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(|q, item| match q {
        "spawn" if item["tab"] == "a" => json!({"status": "starting", "botChatId": "bot-1"}),
        _ => default_answer(q, item),
    });
    for (tab, win) in [("a", 1), ("x", 2), ("b", 1)] {
        main.acquire(tab, win, None, true).await;
    }
    let all = tokio::spawn(crate::pool::ipc_tabs_for_window(Some(main.instance), 1));
    while !all.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    let rows = all.await.unwrap().unwrap();
    // The same rows main's `tabsForWindow` reads: acquisition order, the bot chat main named on its own tab only.
    assert_eq!(rows, main.call("tabsForWindow", json!({"win": 1})).await);
    let ids: Vec<&str> = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["tabId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(rows[0]["botChatId"], "bot-1");
    assert!(rows[1].get("botChatId").is_none());
    // Idle release and resource usage read it on `memoryTabs` too.
    let memory = main.call("memoryTabs", json!({})).await;
    let bot_of = |tab: &str| {
        memory
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["tabId"] == tab)
            .map(|row| row.get("botChatId").cloned())
            .unwrap()
    };
    assert_eq!(bot_of("a"), Some(json!("bot-1")));
    assert_eq!(bot_of("x"), None);
    // A pool main never opened has no tabs.
    assert_eq!(
        crate::pool::ipc_tabs_for_window(Some(u64::MAX), 1)
            .await
            .unwrap(),
        json!([])
    );
}

/// What main heard of tab activity, by type, in order.
fn activities(main: &Main, kind: &str) -> Vec<Value> {
    main.asked
        .iter()
        .filter(|(q, item)| q == "announce" && item["activity"]["type"] == kind)
        .map(|(_, item)| item["activity"].clone())
        .collect()
}

/// A run started by a message of the session saved as `chat`, carrying request `m-1`.
fn bot_run() -> Value {
    let text = crate::agentctl::service::wrap::wrap_agent_message(
        "Fill in the form.\n\n[momo request m-1]",
        "Ada",
        Some("chat"),
    );
    json!([{"type": "agent_start"}, {"type": "message_end", "message": {"role": "user", "text": text}}])
}

fn ask_feed(tab: &str, request: &Value) -> Value {
    json!({"tab": tab, "event": "extensionUi",
           "payload": {"request": request, "kinds": {"blocking": true, "signIn": false, "approval": false}}})
}

#[tokio::test]
async fn a_bot_s_question_waits_off_the_owner_s_windows_and_shows_in_its_chat_once_escalated() {
    let mut main = Main::start(opts()).await;
    main.acquire("work", 1, None, false).await;
    main.acquire("chat", 2, None, false).await;
    main.call(
        "delegatedPrompt",
        json!({"tab": "work", "text": bot_run()[1]["message"]["text"]}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "work", "event": "events", "payload": bot_run()}),
    )
    .await;
    let request = json!({"type": "extension_ui_request", "id": "r1", "method": "form", "html": "<form></form>"});
    main.call("feed", ask_feed("work", &request)).await;
    // No window shows it, and only the held announcement goes out: nobody is told of an ask yet.
    assert!(main.sends("EXTENSION_UI").is_empty());
    assert!(activities(&main, "ask").is_empty());
    let held = activities(&main, "askHeld");
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["origin"], json!({"session": "chat", "mark": "m-1"}));
    assert_eq!(
        main.call("openRequests", json!({"win": 1})).await,
        json!([])
    );
    // The bot holds it: still nobody's card.
    assert_eq!(
        main.call(
            "routeAsk",
            json!({"tab": "work", "id": "r1", "chat": "/s/1_chat.jsonl"})
        )
        .await,
        true
    );
    assert!(main.sends("EXTENSION_UI").is_empty());
    assert!(activities(&main, "ask").is_empty());
    // Passed on: it shows in the bot chat's window, under that chat, and nowhere else.
    assert_eq!(
        main.call(
            "routeAsk",
            json!({"tab": "work", "id": "r1", "chat": "chat", "escalate": true})
        )
        .await,
        true
    );
    let shown = main.sends("EXTENSION_UI");
    let mut shown_request = request.clone();
    shown_request["id"] = json!("momo-escalated:r1");
    assert_eq!(
        shown,
        vec![(vec![2], json!({"tabId": "chat", "request": shown_request}))]
    );
    assert_eq!(
        main.call("openRequests", json!({"win": 1})).await,
        json!([])
    );
    assert_eq!(
        main.call("openRequests", json!({"win": 2})).await,
        json!([{"tabId": "chat", "request": shown_request}])
    );
    // The owner answers it there: the answer goes to the tab that asked, once.
    let answer = json!({"token": 1, "id": shown_request["id"], "tab": "chat", "frame": {"type": "extension_ui_response", "id": shown_request["id"], "data": {}}, "responder": 2});
    main.call("routeSideChannel", answer.clone()).await;
    for _ in 0..10 {
        main.call("size", json!({})).await;
    }
    main.call("routeSideChannel", answer).await;
    let delivered: Vec<&Value> = main
        .asked
        .iter()
        .filter(|(q, _)| q == "sideChannelLater")
        .map(|(_, item)| item)
        .collect();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["tab"], "work");
    assert_eq!(delivered[0]["frame"]["id"], "r1");
    assert_eq!(activities(&main, "askClosed").len(), 1);
    assert_eq!(
        main.call("openRequests", json!({"win": 2})).await,
        json!([])
    );
}

/// #1040: the bot that passed a form on hears what the owner chose, and never what was typed at a form for a secret: the
/// words that say so are often only in the form's text, its field being called `value`.
#[tokio::test]
async fn a_bot_hears_the_answer_of_a_form_it_passed_on_but_never_a_secret() {
    let mut main = bot_work().await;
    let typed = || json!({"value": "482913"});
    let cases = [
        (
            r#"<form><p>인증 코드</p><input name="value"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><p>인증 <b>코드</b></p><input name="value"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><p>pass<b>word</b></p><input name="value"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><p>API&nbsp;key</p><input name="value"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><p>&#51064;증 코드</p><input name="value"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><input name="value" type="password"></form>"#,
            typed(),
            "submitted",
        ),
        (
            r#"<form><input name="value" placeholder="Token"></form>"#,
            typed(),
            "submitted",
        ),
        (
            "<form></form>",
            json!({"name": "Sam", "password": "hunter2"}),
            "name: Sam",
        ),
        ("<form></form>", json!({"password": "hunter2"}), "submitted"),
        ("<form></form>", json!({}), "submitted"),
        // What an A2UI surface asked is not in its form.
        (
            r#"<form><textarea name="a2ui_answer"></textarea></form>"#,
            json!({"a2ui_answer": r#"{"name":"send","context":{"value":"482913"}}"#}),
            "submitted",
        ),
        (
            r#"<form><p>색상을 골라 주세요</p><input name="value"></form>"#,
            json!({"value": "blue"}),
            "value: blue",
        ),
    ];
    for (html, data, heard) in cases {
        let request = json!({"method": "form", "html": html});
        let said = heard_of(&mut main, request, json!({"data": data})).await;
        assert_eq!(said, heard, "{html}");
    }
}

/// #1043: the same for every other question. What it offered is still told, and so is all of an ordinary answer.
#[tokio::test]
async fn no_session_hears_what_was_typed_at_a_question_for_a_secret() {
    let mut main = bot_work().await;
    let value = |value: &str| json!({"value": value});
    let one = |question: Value| json!({"method": "ask", "questions": [question]});
    let given = |picks: Value, typed: &str| json!({"answers": [{"id": "a", "selectedOptions": picks, "customInput": typed}]});
    let mut cases = Vec::new();
    for title in [
        "비밀번호를 입력해 주세요",
        "인증 코드",
        "Paste the API key",
        "access_token",
    ] {
        for method in ["input", "editor", "select"] {
            let request = json!({"method": method, "title": title, "options": ["Skip", "Later"]});
            cases.push((request.clone(), value("482913"), "submitted"));
            if method == "select" {
                cases.push((request, value("Later"), "Later"));
            }
        }
        for asked in [
            json!({"id": "a", "question": title, "options": [{"label": "Skip"}]}),
            json!({"id": "a", "header": title, "question": "Paste it here", "options": ["Skip"]}),
            json!({"id": "a", "context": title, "question": "Value", "options": ["Skip"]}),
        ] {
            cases.push((one(asked.clone()), given(json!([]), "482913"), "submitted"));
            cases.push((
                one(asked.clone()),
                given(json!(["482913"]), ""),
                "submitted",
            ));
            cases.push((one(asked), given(json!(["Skip"]), "482913"), "Skip"));
        }
    }
    // Only an offered choice's own words may say what to type.
    for options in [
        json!([{"label": "계속", "description": "직접 입력란에 인증 코드를 입력하세요"}, {"label": "건너뛰기"}]),
        json!([{"label": "인증 코드 직접 입력"}, {"label": "건너뛰기"}]),
        json!(["인증 코드 직접 입력", "건너뛰기"]),
    ] {
        let asked = one(json!({"id": "a", "question": "어떻게 진행할까요?", "options": options}));
        cases.push((asked.clone(), given(json!([]), "482913"), "submitted"));
        cases.push((
            asked.clone(),
            given(json!(["건너뛰기"]), "482913"),
            "건너뛰기",
        ));
        cases.push((asked, given(json!(["건너뛰기"]), ""), "건너뛰기"));
    }
    let select = json!({"method": "select", "title": "어떻게 진행할까요?", "options": ["계속", "건너뛰기"],
        "optionDetails": [{"description": "인증 코드를 입력하세요"}, {}]});
    cases.push((select.clone(), value("482913"), "submitted"));
    cases.push((select, value("건너뛰기"), "건너뛰기"));
    let two = json!({"method": "ask", "questions": [
        {"id": "a", "question": "Which token?", "options": ["Old", "New"]},
        {"id": "b", "question": "When?", "options": ["Now"]}]});
    cases.extend([
        // The field's own words, where its title says nothing.
        (
            json!({"method": "input", "title": "Value", "placeholder": "Your password"}),
            value("482913"),
            "submitted",
        ),
        (
            json!({"method": "editor", "title": "Fill it in", "prefill": "API key: "}),
            value("482913"),
            "submitted",
        ),
        // Beside another question only the secret one's words go, and an answer to no known question is a secret too.
        (
            two.clone(),
            json!({"answers": [
                {"id": "b", "selectedOptions": ["Now"], "customInput": "after lunch"},
                {"id": "a", "selectedOptions": ["New"], "customInput": "482913"}]}),
            "Now, after lunch, New",
        ),
        (
            two,
            json!({"answers": [{"id": "z", "selectedOptions": [], "customInput": "482913"}]}),
            "submitted",
        ),
        // A credential given unasked is masked, as the question history masks it.
        (
            json!({"method": "input", "title": "Anything else?"}),
            value("use ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
            "use [redacted-secret]",
        ),
        // Ordinary questions.
        (
            json!({"method": "input", "title": "Branch name?"}),
            value("fix/login"),
            "fix/login",
        ),
        (
            json!({"method": "editor", "title": "Release notes", "prefill": "Draft"}),
            value("Draft\nMore"),
            "Draft\nMore",
        ),
        (
            json!({"method": "select", "title": "Which one?", "options": ["A", "B"]}),
            value("B"),
            "B",
        ),
        (
            json!({"method": "confirm", "title": "Delete the token?"}),
            json!({"confirmed": true}),
            "yes",
        ),
        (
            one(json!({"id": "a", "question": "Ship it?", "options": ["Yes", "No"]})),
            given(json!(["Yes"]), "today"),
            "Yes, today",
        ),
    ]);
    let mut wrong = Vec::new();
    for (request, answer, heard) in cases {
        let said = heard_of(&mut main, request.clone(), answer.clone()).await;
        if said != heard {
            wrong.push(format!("{said}, not {heard}: {request} {answer}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What a provider's sign-in asks for need not name a secret (`Paste the redirect URL`); it is one all the same.
#[tokio::test]
async fn no_session_hears_what_was_typed_at_a_sign_in() {
    let mut main = Main::start(opts()).await;
    main.acquire("work", 1, None, false).await;
    main.feed("work", "signIn", json!({"active": ["provider"]}))
        .await;
    let request = json!({"type": "extension_ui_request", "id": "s1", "method": "input", "title": "Paste the redirect URL"});
    main.feed(
        "work",
        "extensionUi",
        json!({"request": request, "kinds": {"blocking": true, "signIn": true, "approval": false}}),
    )
    .await;
    main.call(
        "routeSideChannel",
        json!({"token": 1, "id": "s1", "tab": "work", "responder": 1,
            "frame": {"type": "extension_ui_response", "id": "s1", "value": "http://localhost/?code=482913"}}),
    )
    .await;
    for _ in 0..10 {
        main.call("size", json!({})).await;
    }
    let closed = activities(&main, "askClosed");
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0]["answered"]["choice"], "submitted");
}

/// `work` runs what a bot asked for, whose chat is `chat`.
async fn bot_work() -> Main {
    let mut main = Main::start(opts()).await;
    main.acquire("work", 1, None, false).await;
    main.acquire("chat", 2, None, false).await;
    main.call(
        "delegatedPrompt",
        json!({"tab": "work", "text": bot_run()[1]["message"]["text"]}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "work", "event": "events", "payload": bot_run()}),
    )
    .await;
    main
}

/// What the session that asked for the work is told of `answer`, given by the owner to `work`'s `request`: in the bot's
/// chat where the bot passed it on, else in the work's own tab (only an `ask` and a form go to the bot).
async fn heard_of(main: &mut Main, mut request: Value, answer: Value) -> Value {
    let at = activities(main, "askClosed").len();
    let id = format!("f{at}");
    request["type"] = json!("extension_ui_request");
    request["id"] = json!(id);
    main.call("feed", ask_feed("work", &request)).await;
    let passed_on = matches!(request["method"].as_str(), Some("ask" | "form"));
    let (tab, responder, shown) = if passed_on {
        main.call(
            "routeAsk",
            json!({"tab": "work", "id": id, "chat": "chat", "escalate": true}),
        )
        .await;
        ("chat", 2, format!("momo-escalated:{id}"))
    } else {
        ("work", 1, id)
    };
    let mut frame = answer;
    frame["type"] = json!("extension_ui_response");
    frame["id"] = json!(shown);
    main.call(
        "routeSideChannel",
        json!({"token": at + 1, "id": shown, "tab": tab, "responder": responder, "frame": frame}),
    )
    .await;
    for _ in 0..10 {
        main.call("size", json!({})).await;
    }
    let closed = activities(main, "askClosed");
    assert_eq!(closed.len(), at + 1, "{request}");
    closed[at]["answered"]["choice"].clone()
}

#[tokio::test]
async fn the_owner_s_own_run_and_a_bot_message_that_only_joined_it_keep_today_s_card() {
    let mut main = Main::start(opts()).await;
    main.acquire("work", 1, None, false).await;
    // The owner's own prompt started the run; a bot's message steered in later changes nothing.
    let run = bot_run();
    let steer = &run[1];
    main.call(
        "delegatedPrompt",
        json!({"tab": "work", "text": steer["message"]["text"]}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "work", "event": "events", "payload": [
            {"type": "agent_start"},
            {"type": "message_end", "message": {"role": "user", "text": "Do the thing"}},
            {"type": "message_end", "message": {"role": "assistant"}},
            steer,
        ]}),
    )
    .await;
    let request =
        json!({"type": "extension_ui_request", "id": "r1", "method": "confirm", "title": "Go?"});
    main.call("feed", ask_feed("work", &request)).await;
    assert_eq!(main.sends("EXTENSION_UI")[0].0, vec![1]);
    assert_eq!(activities(&main, "ask").len(), 1);
    assert!(activities(&main, "askHeld").is_empty());
    // A run the bot's message started, whose question the core leaves with the owner: shown then, and announced.
    // Replaying the wrapped text after that steer was consumed does not authorize a new turn.
    main.call(
        "feed",
        json!({"tab": "work", "event": "events", "payload": run}),
    )
    .await;
    let copied =
        json!({"type": "extension_ui_request", "id": "copy", "method": "ask", "questions": []});
    main.call("feed", ask_feed("work", &copied)).await;
    assert!(activities(&main, "askHeld").is_empty());
    main.call(
        "delegatedPrompt",
        json!({"tab": "work", "text": steer["message"]["text"]}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "work", "event": "events", "payload": bot_run()}),
    )
    .await;
    let held =
        json!({"type": "extension_ui_request", "id": "r2", "method": "ask", "questions": []});
    main.call("feed", ask_feed("work", &held)).await;
    assert_eq!(main.sends("EXTENSION_UI").len(), 2);
    assert_eq!(
        main.call("routeAsk", json!({"tab": "work", "id": "r2"}))
            .await,
        true
    );
    let sent = main.sends("EXTENSION_UI");
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2].0, vec![1]);
    assert_eq!(sent[2].1["request"], held);
    assert_eq!(activities(&main, "ask").len(), 3);
    // Decided once: a second word changes nothing.
    assert_eq!(
        main.call("routeAsk", json!({"tab": "work", "id": "r2"}))
            .await,
        false
    );
    // A tool approval of a bot's run is never held.
    let approval = json!({"type": "extension_ui_request", "id": "r3", "method": "select", "title": "Allow tool: bash", "options": ["Approve", "Deny"]});
    main.call(
        "feed",
        json!({"tab": "work", "event": "extensionUi",
               "payload": {"request": approval, "kinds": {"blocking": true, "signIn": false, "approval": true}}}),
    )
    .await;
    assert_eq!(main.sends("EXTENSION_UI").len(), 4);
}

#[tokio::test]
async fn persists_and_restores_per_tab_backend_and_resume_handle() {
    let mut main = Main::start(json!({})).await;
    let codex = json!({"kind": "provider_cli", "provider": "codex"});
    let direct = json!({"kind": "direct_api", "provider": "anthropic"});

    // Acquire tab with explicit non-OMP backend.
    let res = main
        .call(
            "acquire",
            json!({
                "cwd": "/repo",
                "win": 1,
                "tab": "t-codex",
                "kind": "agent",
                "fresh": true,
                "backend": codex,
            }),
        )
        .await;
    assert_eq!(res["ok"], true);
    let spawn_ask = main
        .asked
        .iter()
        .find(|(q, item)| q == "spawn" && item["tab"] == "t-codex")
        .expect("spawn asked");
    assert_eq!(spawn_ask.1["backend"], codex);

    // Switch tab backend to Direct API Anthropic via setTabBackend.
    let switched = main
        .call(
            "setTabBackend",
            json!({"win": 1, "tab": "t-codex", "backend": direct}),
        )
        .await;
    assert_eq!(switched, true);
    assert!(main.asked.iter().any(|(q, item)| q == "switchBackend"
        && item["tab"] == "t-codex"
        && item["backend"] == direct));

    // Feed a resume handle from the non-OMP sidecar.
    let resume_handle = json!({
        "backend": direct,
        "nativeId": "direct:t-codex",
        "cwd": "/repo",
        "checkpointCursor": "4"
    });
    main.call(
        "feed",
        json!({"tab": "t-codex", "event": "resumeHandle", "payload": resume_handle}),
    )
    .await;

    // Layout snapshot includes per-tab backend and resumeHandle.
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout["tabs"][0]["backend"], direct);
    assert_eq!(
        layout["tabs"][0]["resumeHandle"]["nativeId"],
        "direct:t-codex"
    );

    // A native resume handle now claims its session file. The live tab
    // prevents a second writer until it releases that ownership.
    assert_eq!(layout["tabs"][0]["sessionPath"], "direct:t-codex");
    assert_eq!(
        main.call("restoreLayout", json!({"win": 2, "layout": layout}))
            .await,
        0
    );
    assert_eq!(
        main.call("releaseTab", json!({"tab": "t-codex"})).await,
        true
    );
    // Restoring the layout in a fresh window passes both backend and resumeHandle to `spawn`.
    let restored_count = main
        .call("restoreLayout", json!({"win": 2, "layout": layout}))
        .await;
    assert_eq!(restored_count, 1);
    let restored_spawn = main
        .asked
        .iter()
        .rev()
        .find(|(q, item)| q == "spawn" && item["win"] == 2)
        .expect("restored spawn asked");
    assert_eq!(restored_spawn.1["backend"], direct);
    assert_eq!(
        restored_spawn.1["resumeHandle"]["nativeId"],
        "direct:t-codex"
    );
}

/// The same, through the saved layout's real reading at launch (`layout` `sanitize`, what `readSavedTabLayouts` calls):
/// the typed name and its source survive it into `acquire`, so the restarted lane starts with the name; a source the
/// layout cannot vouch for is dropped.
#[tokio::test]
async fn a_typed_title_without_a_handle_survives_the_launchs_layout_reading() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_string_lossy().into_owned();
    let mut main = Main::start(json!({})).await;
    let claude = json!({"kind": "provider_cli", "provider": "claude_code"});
    main.call(
        "acquire",
        json!({"cwd": cwd, "win": 1, "tab": "t-cc", "kind": "agent", "fresh": true, "backend": claude}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-cc", "event": "sessionInfoUpdate", "payload": {"title": "내 결제 작업", "titleSource": "user"}}),
    )
    .await;
    let mut saved = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    // The harness reports every tab's folder as `/work`; the launch's reading checks the folder on disk.
    saved["tabs"][0]["cwd"] = json!(cwd);
    let mut forged = saved.clone();
    forged["tabs"][0]["titleSource"] = json!("evil");
    let layout_instance = NEXT_INSTANCE.fetch_add(1, Ordering::SeqCst);
    main.request(
        "hub.open",
        json!({"id": layout_instance, "kind": "layout", "opts": {}}),
    )
    .await;
    let read = main
        .request(
            "hub.call",
            json!({"to": layout_instance, "method": "sanitize",
                   "params": {"value": [saved, forged], "many": true, "asked": false}}),
        )
        .await;
    let layouts = read["layout"].as_array().unwrap();
    assert_eq!(layouts[0]["tabs"][0]["titleSource"], "user", "{read}");
    assert!(layouts[1]["tabs"][0].get("titleSource").is_none(), "{read}");

    assert_eq!(
        main.call(
            "restoreLayout",
            json!({"win": 2, "layout": layouts[0].clone()})
        )
        .await,
        1
    );
    let spawn = main
        .asked
        .iter()
        .rev()
        .find(|(q, item)| q == "spawn" && item["win"] == 2)
        .expect("restored spawn asked");
    assert_eq!(
        spawn.1["restoredAccount"]["sessionTitle"]["text"],
        "내 결제 작업"
    );
    assert_eq!(spawn.1["restoredAccount"]["sessionTitle"]["source"], "user");
}

/// A Claude Code tab renamed before its first message has no handle to carry the name: the layout keeps it with its
/// source, and a restart's spawn hands both to the new lane, so the first automatic title never replaces it. A handle
/// renamed later reaches the windows at once (TAB_STATUS), so a tab closed right after a rename keeps the new name in
/// its closed-tab entry and reopens under it.
#[tokio::test]
async fn a_typed_title_without_a_handle_survives_a_restart_and_a_renamed_handle_reaches_the_windows()
 {
    let mut main = Main::start(json!({})).await;
    let claude = json!({"kind": "provider_cli", "provider": "claude_code"});
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-cc", "kind": "agent", "fresh": true, "backend": claude}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-cc", "event": "sessionInfoUpdate", "payload": {"title": "내 결제 작업", "titleSource": "user"}}),
    )
    .await;
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout["tabs"][0]["title"], "내 결제 작업", "{layout}");
    assert_eq!(layout["tabs"][0]["titleSource"], "user", "{layout}");
    assert!(layout["tabs"][0].get("resumeHandle").is_none());

    assert_eq!(
        main.call("restoreLayout", json!({"win": 2, "layout": layout}))
            .await,
        1
    );
    let spawn = main
        .asked
        .iter()
        .rev()
        .find(|(q, item)| q == "spawn" && item["win"] == 2)
        .expect("restored spawn asked");
    assert_eq!(
        spawn.1["restoredAccount"]["sessionTitle"]["text"],
        "내 결제 작업"
    );
    assert_eq!(spawn.1["restoredAccount"]["sessionTitle"]["source"], "user");
    // The restored tab, asleep until shown, saves the source again.
    let again = main.call("tabLayoutForWindow", json!({"win": 2})).await;
    assert_eq!(again["tabs"][0]["titleSource"], "user", "{again}");

    // An OMP tab's title has no source: nothing rides along.
    main.call(
        "feed",
        json!({"tab": "t-cc", "event": "sessionInfoUpdate", "payload": {"title": "stock title"}}),
    )
    .await;
    let plain = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert!(plain["tabs"][0].get("titleSource").is_none(), "{plain}");

    // A renamed handle (the lane saves it before it announces the name) reaches the windows with it.
    let before = main.sends("TAB_STATUS").len();
    let renamed = json!({
        "backend": claude, "nativeId": "sess-1",
        "metadata": {"sessionTitle": "B", "sessionTitleSource": "user"},
    });
    main.call(
        "feed",
        json!({"tab": "t-cc", "event": "resumeHandle", "payload": renamed}),
    )
    .await;
    let pushed = main.sends("TAB_STATUS");
    assert!(
        pushed[before..]
            .iter()
            .any(|(_, data)| data["tabId"] == "t-cc"
                && data["resumeHandle"]["metadata"]["sessionTitle"] == "B"),
        "{pushed:?}"
    );
}

/// A Codex tab asleep when the person renames its row (`sessions.rename` of its conversation id, v0.7.4 refused it as an
/// invalid path): its handle and layout keep the typed name as its lane's own rename would, so its next start shows it
/// and no automatic title replaces it. An OMP tab's name stays its file's: no source rides along.
#[tokio::test]
async fn an_asleep_tab_of_another_backend_keeps_a_typed_name_on_its_handle() {
    let mut main = Main::start(json!({})).await;
    let codex = json!({"kind": "provider_cli", "provider": "codex"});
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-cx", "kind": "agent", "fresh": true, "backend": codex}),
    )
    .await;
    let handle = json!({
        "backend": codex, "nativeId": "thread_1",
        "metadata": {"sessionTitle": "Auto", "sessionTitleSource": "auto"},
    });
    main.call(
        "feed",
        json!({"tab": "t-cx", "event": "resumeHandle", "payload": handle}),
    )
    .await;
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-omp", "kind": "agent", "fresh": true}),
    )
    .await;
    let asked = main.asked.len();
    // Main sends `wt` with every call while it saves window layouts (sidecar-pool.ts `#call`).
    main.call(
        "noteSessionName",
        json!({"tab": "t-cx", "title": "결제 버그", "wt": true}),
    )
    .await;
    // The rename itself saves the window's layout: an approved quit (⌘Q) writes none, so nothing later would.
    let saved = main.asked[asked..]
        .iter()
        .rev()
        .find(|(method, item)| method == "onWindowTabsChanged" && item["win"] == 1)
        .map(|(_, item)| item["layout"]["tabs"][0].clone())
        .expect("the rename saves the window's layout");
    assert_eq!(saved["title"], "결제 버그", "{saved}");
    assert_eq!(saved["titleSource"], "user", "{saved}");
    assert_eq!(
        saved["resumeHandle"]["metadata"]["sessionTitle"],
        "결제 버그"
    );
    main.call(
        "noteSessionName",
        json!({"tab": "t-omp", "title": "stock name"}),
    )
    .await;
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    let cx = &layout["tabs"][0];
    assert_eq!(cx["backend"], codex, "{layout}");
    assert_eq!(cx["title"], "결제 버그", "{layout}");
    assert_eq!(cx["titleSource"], "user", "{layout}");
    assert_eq!(cx["resumeHandle"]["metadata"]["sessionTitle"], "결제 버그");
    assert_eq!(cx["resumeHandle"]["metadata"]["sessionTitleSource"], "user");
    let omp = &layout["tabs"][1];
    assert_eq!(omp["title"], "stock name", "{layout}");
    assert!(omp.get("titleSource").is_none(), "{layout}");
}

#[tokio::test]
async fn a_worker_retiring_before_get_state_owns_the_promoted_journal_and_keeps_its_title() {
    let mut main = Main::start(json!({})).await;
    let backend = json!({"kind":"provider_cli","provider":"codex"});
    main.call(
        "acquire",
        json!({"cwd":"/repo","win":1,"tab":"worker","kind":"agent","fresh":true,"backend":backend}),
    )
    .await;
    main.feed(
        "worker",
        "resumeHandle",
        json!({"backend":backend,"nativeId":"momo-pending-worker"}),
    )
    .await;
    main.feed(
        "worker",
        "sessionInfoUpdate",
        json!({"title":"Worker name","titleSource":"user"}),
    )
    .await;
    main.feed(
        "worker",
        "resumeHandle",
        json!({"backend":backend,"nativeId":"worker-thread"}),
    )
    .await;
    assert_eq!(main.owner("worker-thread", None).await["tabId"], "worker");
    main.feed(
        "worker",
        "sessionInfoUpdate",
        json!({"title":"[momo-retry-turn]"}),
    )
    .await;
    let layout = main.call("tabLayoutForWindow", json!({"win":1})).await;
    assert_eq!(layout["tabs"][0]["sessionPath"], "worker-thread");
    assert_eq!(layout["tabs"][0]["title"], "Worker name");
}

#[tokio::test]
async fn a_closed_antigravity_tab_lists_its_resume_handle_and_reopens_on_its_backend_and_journal() {
    let mut main = Main::start(json!({})).await;
    let agy = json!({"kind": "provider_cli", "provider": "antigravity"});
    main.acquire("t-other", 1, None, false).await;
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-agy", "kind": "agent", "fresh": true, "backend": agy}),
    )
    .await;
    // A first message agy never got: the turn end hands the tab its Momo journal id.
    let pending = json!({"backend": agy, "nativeId": "momo-pending-0a1b", "cwd": "/repo"});
    main.call(
        "feed",
        json!({"tab": "t-agy", "event": "resumeHandle", "payload": pending}),
    )
    .await;
    // The window's tab list carries the handle, so Reopen Closed Tab can hand it back after the tab is gone.
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    let listed = tabs
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["tabId"] == "t-agy")
        .unwrap();
    assert_eq!(listed["backend"], agy);
    assert_eq!(listed["resumeHandle"], pending);
    assert_eq!(main.call("releaseTab", json!({"tab": "t-agy"})).await, true);

    main.call(
        "acquire",
        json!({
            "cwd": "/repo", "win": 1, "tab": "t-reopened", "kind": "agent", "fresh": false,
            "sessionPath": pending["nativeId"], "backend": listed["backend"], "resumeHandle": listed["resumeHandle"],
        }),
    )
    .await;
    let spawn = main
        .asked
        .iter()
        .find(|(q, item)| q == "spawn" && item["tab"] == "t-reopened")
        .expect("reopen spawn asked");
    assert_eq!(spawn.1["backend"], agy);
    assert_eq!(spawn.1["resumeHandle"], pending);
    assert_eq!(spawn.1["fresh"], false);
    assert_eq!(spawn.1["sessionPath"], pending["nativeId"]);
}

#[tokio::test]
async fn an_open_already_in_flight_still_finds_the_holder_after_cli_promotion() {
    let mut main = Main::start(opts()).await;
    let pending = "momo-pending-race";
    main.acquire("bot", 1, Some(pending), false).await;
    for current in ["thread-1", "another-conversation"] {
        main.call(
            "feed",
            json!({"tab":"bot","event":"session","payload":{"sessionFile":current}}),
        )
        .await;
        let owner = main.call("sessionOwner", json!({"path":pending})).await;
        if current == "thread-1" {
            assert_eq!(owner["tabId"], "bot");
        } else {
            assert!(owner.is_null());
        }
    }
}

/// ⌘N on an Antigravity tab before its first prompt: the new conversation has no handle (`resumeHandle: None` until agy
/// answers), so the lane's `null` handle must make the pool forget the old handle and journal. A restart (the saved
/// layout restored) then opens a clean session, never the old conversation.
#[tokio::test]
async fn a_new_antigravity_session_without_a_handle_is_not_restored_as_the_old_one() {
    let mut main = Main::start(json!({})).await;
    let agy = json!({"kind": "provider_cli", "provider": "antigravity"});
    let old = json!({"backend": agy, "nativeId": "momo-pending-old", "cwd": "/repo"});
    main.call(
        "acquire",
        json!({
            "cwd": "/repo", "win": 1, "tab": "t-agy", "kind": "agent", "fresh": false,
            "sessionPath": "momo-pending-old", "backend": agy, "resumeHandle": old,
        }),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-agy", "event": "resumeHandle", "payload": old}),
    )
    .await;
    let before = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(before["tabs"][0]["resumeHandle"], old);
    assert_eq!(before["tabs"][0]["sessionPath"], "momo-pending-old");

    // ⌘N: the lane clears the handle; agy gives the new conversation none until its first prompt.
    main.call(
        "feed",
        json!({"tab": "t-agy", "event": "resumeHandle", "payload": null}),
    )
    .await;
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert!(layout["tabs"][0].get("resumeHandle").is_none(), "{layout}");
    assert!(layout["tabs"][0].get("sessionPath").is_none(), "{layout}");
    assert_eq!(layout["tabs"][0]["backend"], agy);
    let tabs = main.call("tabsForWindow", json!({"win": 1})).await;
    assert!(tabs[0]["resumeHandle"].is_null(), "{tabs}");

    // The restart: the saved layout opens a clean session on the same backend.
    let restored = main
        .call("restoreLayout", json!({"win": 2, "layout": layout}))
        .await;
    assert_eq!(restored, 1);
    let spawn = main
        .asked
        .iter()
        .rev()
        .find(|(q, item)| q == "spawn" && item["win"] == 2)
        .expect("restored spawn asked");
    assert_eq!(spawn.1["backend"], agy);
    assert!(spawn.1["resumeHandle"].is_null(), "{}", spawn.1);
    assert!(spawn.1["sessionPath"].is_null(), "{}", spawn.1);
}

#[tokio::test]
async fn set_tab_backend_is_noop_when_unchanged_rejects_busy_and_waits_for_host_confirmation() {
    let mut main = Main::start(json!({})).await;
    let codex = json!({"kind": "provider_cli", "provider": "codex"});
    let direct = json!({"kind": "direct_api", "provider": "anthropic"});
    let claude = json!({"kind": "provider_cli", "provider": "claude_code"});

    main.call(
        "acquire",
        json!({
            "cwd": "/repo",
            "win": 1,
            "tab": "t-guard",
            "kind": "agent",
            "fresh": true,
            "backend": codex,
        }),
    )
    .await;
    let initial_handle = json!({
        "backend": codex,
        "nativeId": "codex-thread-42",
        "cwd": "/repo"
    });
    main.call(
        "feed",
        json!({"tab": "t-guard", "event": "resumeHandle", "payload": initial_handle}),
    )
    .await;

    // R2-P1-6: Re-selecting already-active backend is a clean no-op (no switchBackend ask, handle preserved).
    let before_asks = main
        .asked
        .iter()
        .filter(|(q, _)| q == "switchBackend")
        .count();
    let noop = main
        .call(
            "setTabBackend",
            json!({"win": 1, "tab": "t-guard", "backend": codex}),
        )
        .await;
    // R11 P2-9: A no-op answers `"unchanged"`, so main neither commits nor bumps its selection version.
    assert_eq!(noop, "unchanged");
    assert_eq!(
        main.asked
            .iter()
            .filter(|(q, _)| q == "switchBackend")
            .count(),
        before_asks
    );
    let layout_after_noop = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(
        layout_after_noop["tabs"][0]["resumeHandle"]["nativeId"],
        "codex-thread-42"
    );

    // R2-P1-6: Attempting to switch while a turn is actively running is explicitly rejected as busy,
    // including when re-selecting the already-active backend (busy guard runs BEFORE no-op check!).
    main.call(
        "feed",
        json!({"tab": "t-guard", "event": "events", "payload": [{"type": "agent_start"}]}),
    )
    .await;
    let busy_same_reply = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabBackend",
                "params": {"win": 1, "tab": "t-guard", "backend": codex, "now": 995}
            }),
        )
        .await;
    assert_eq!(busy_same_reply["ok"], false);
    assert_eq!(busy_same_reply["error"]["code"], "busy");

    let busy_reply = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabBackend",
                "params": {"win": 1, "tab": "t-guard", "backend": direct, "now": 1_000}
            }),
        )
        .await;
    assert_eq!(busy_reply["ok"], false);
    assert_eq!(busy_reply["error"]["code"], "busy");
    assert_eq!(
        main.asked
            .iter()
            .filter(|(q, _)| q == "switchBackend")
            .count(),
        before_asks
    );

    // End the turn so the tab is idle again.
    main.call(
        "feed",
        json!({"tab": "t-guard", "event": "events", "payload": [{"type": "agent_end", "messages": [], "isTerminal": true}]}),
    )
    .await;

    // R2-P1-5: When the host/remote ignores or rejects switchBackend (returns false), pool state stays unchanged.
    main.answer = Box::new(|q, item| {
        if q == "switchBackend" {
            json!(false)
        } else {
            default_answer(q, item)
        }
    });
    let rejected = main
        .call(
            "setTabBackend",
            json!({"win": 1, "tab": "t-guard", "backend": claude}),
        )
        .await;
    assert_eq!(rejected, false);
    let layout_after_reject = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout_after_reject["tabs"][0]["backend"], codex);
    assert_eq!(
        layout_after_reject["tabs"][0]["resumeHandle"]["nativeId"],
        "codex-thread-42"
    );
}

#[tokio::test]
async fn set_tab_selection_validates_account_enforces_busy_guard_and_supports_fast_in_lane_model_switch()
 {
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let acct1 = reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
            label: "Anthropic A".into(),
            api_key: "sk-ant-pool-test-a-123456".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let acct2 = reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Google),
            label: "Google B".into(),
            api_key: "AIzaSyPoolTestGoogleB123456".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();

    let mut main = Main::start(json!({
        "accountsDir": profile.path().to_string_lossy(),
    }))
    .await;
    let anthropic = json!({"kind": "direct_api", "provider": "anthropic"});
    let google = json!({"kind": "direct_api", "provider": "google"});

    main.call(
        "acquire",
        json!({
            "cwd": "/repo",
            "win": 1,
            "tab": "t-sel",
            "kind": "agent",
            "fresh": true,
            "backend": anthropic,
            "accountId": acct1.id,
            "modelId": "claude-sonnet-4-6",
        }),
    )
    .await;
    main.call(
        "feed",
        json!({
            "tab": "t-sel",
            "event": "resumeHandle",
            "payload": {
                "backend": anthropic,
                "nativeId": "direct:t-sel-1",
                "cwd": "/repo"
            }
        }),
    )
    .await;

    // Missing tab is rejected explicitly with `tab_not_found` (never silently returns true).
    let missing_tab = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabSelection",
                "params": {
                    "win": 1,
                    "tab": "t-does-not-exist",
                    "accountId": acct1.id,
                    "modelId": "claude-opus-4-6",
                    "now": 990
                }
            }),
        )
        .await;
    assert_eq!(missing_tab["ok"], false);
    assert_eq!(missing_tab["error"]["code"], "tab_not_found");

    // Unregistered account is rejected.
    let bad_acct = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabSelection",
                "params": {
                    "win": 1,
                    "tab": "t-sel",
                    "accountId": "acc_unknown",
                    "modelId": "claude-opus-4-6",
                    "now": 1_000
                }
            }),
        )
        .await;
    assert_eq!(bad_acct["ok"], false);
    assert_eq!(bad_acct["error"]["code"], "invalid_account");

    // Same account + different model: fast in-lane update without switchBackend ask and preserving resumeHandle!
    let switches_before = main
        .asked
        .iter()
        .filter(|(q, _)| q == "switchBackend")
        .count();
    let fast_ok = main
        .call(
            "setTabSelection",
            json!({
                "win": 1,
                "tab": "t-sel",
                "accountId": acct1.id,
                "modelId": "claude-opus-4-6",
            }),
        )
        .await;
    assert_eq!(fast_ok, true);
    assert_eq!(
        main.asked
            .iter()
            .filter(|(q, _)| q == "switchBackend")
            .count(),
        switches_before
    );
    let layout_fast = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout_fast["tabs"][0]["accountId"], acct1.id);
    assert_eq!(layout_fast["tabs"][0]["modelId"], "claude-opus-4-6");
    assert_eq!(
        layout_fast["tabs"][0]["resumeHandle"]["nativeId"],
        "direct:t-sel-1"
    );

    // Busy-turn guard rejects switching while streaming — INCLUDING re-selecting the EXACT SAME
    // (accountId, modelId) AND even when given an unknown account (busy runs BEFORE no-op & lookup!).
    main.call(
        "feed",
        json!({"tab": "t-sel", "event": "events", "payload": [{"type": "agent_start"}]}),
    )
    .await;
    let busy_same = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabSelection",
                "params": {
                    "win": 1,
                    "tab": "t-sel",
                    "accountId": acct1.id,
                    "modelId": "claude-opus-4-6",
                    "now": 1_005
                }
            }),
        )
        .await;
    assert_eq!(busy_same["ok"], false);
    assert_eq!(busy_same["error"]["code"], "busy");

    let busy_unknown = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabSelection",
                "params": {
                    "win": 1,
                    "tab": "t-sel",
                    "accountId": "acc_unknown",
                    "modelId": "claude-opus-4-6",
                    "now": 1_008
                }
            }),
        )
        .await;
    assert_eq!(busy_unknown["ok"], false);
    assert_eq!(busy_unknown["error"]["code"], "busy");

    let busy_res = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabSelection",
                "params": {
                    "win": 1,
                    "tab": "t-sel",
                    "accountId": acct2.id,
                    "modelId": "gemini-2.5-pro",
                    "now": 1_010
                }
            }),
        )
        .await;
    assert_eq!(busy_res["ok"], false);
    assert_eq!(busy_res["error"]["code"], "busy");

    // End the turn and switch to account 2 (Google Direct API).
    main.call(
        "feed",
        json!({"tab": "t-sel", "event": "events", "payload": [{"type": "agent_end", "messages": [], "isTerminal": true}]}),
    )
    .await;
    let switched = main
        .call(
            "setTabSelection",
            json!({
                "win": 1,
                "tab": "t-sel",
                "accountId": acct2.id,
                "modelId": "gemini-2.5-pro",
            }),
        )
        .await;
    assert_eq!(switched, true);
    let layout_switched = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout_switched["tabs"][0]["accountId"], acct2.id);
    assert_eq!(layout_switched["tabs"][0]["backend"], google);
    assert_eq!(layout_switched["tabs"][0]["modelId"], "gemini-2.5-pro");
    assert!(layout_switched["tabs"][0].get("resumeHandle").is_none());
}

#[tokio::test]
async fn saved_omp_tab_keeps_the_account_and_backend_resolved_at_spawn() {
    let mut main = Main::start(json!({})).await;
    let cli = json!({"kind": "provider_cli", "provider": "codex"});
    let backend = cli.clone();
    main.answer = Box::new(move |q, item| match q {
        "spawn" => json!({"status":"asleep", "backend":backend,"accountId":"current"}),
        _ => default_answer(q, item),
    });
    main.call("acquire", json!({"cwd":"/work","kind":"agent","win":1,"tab":"legacy",
        "backend":{"kind":"omp"},"accountId":"removed","modelId":"old","subProvider":"old-provider"})).await;
    let layout = main.call("tabLayoutForWindow", json!({"win":1})).await;
    let tab = &layout["tabs"][0];
    assert_eq!(tab["backend"], cli);
    assert_eq!(tab["accountId"], "current");
    assert!(tab["modelId"].is_null() && tab["subProvider"].is_null());
}

#[tokio::test]
async fn zero_accounts_never_auto_spawns_stock_omp_and_emits_needs_account() {
    let profile = tempfile::tempdir().unwrap();
    let empty_reg = crate::accounts::registry_for_dir(profile.path());

    let mut main = Main::start(json!({
        "accountsDir": profile.path().to_string_lossy(),
    }))
    .await;
    // Acquire an unbound tab (no backend, no accountId) with 0 registered accounts.
    main.call(
        "acquire",
        json!({
            "cwd": "/repo",
            "win": 1,
            "tab": "t-zero",
            "kind": "agent",
            "fresh": true,
        }),
    )
    .await;

    // MUST NEVER ask host to `"start"` (spawn stock OMP against host `~/.omp`).
    assert_eq!(
        main.asked.iter().filter(|(q, _)| q == "start").count(),
        0,
        "0-account profile must never auto-spawn stock OMP"
    );

    // Explicit `startTab` ALSO refuses to spawn stock OMP and returns `false`.
    let started = main.call("startTab", json!({"tab": "t-zero"})).await;
    assert_eq!(started, false);
    assert_eq!(main.asked.iter().filter(|(q, _)| q == "start").count(), 0);

    // Tab status/failure reports `needs_account`.
    let status_pushed = main
        .items
        .iter()
        .rev()
        .find(|p| {
            p["k"] == "send" && p["channel"] == "TAB_STATUS" && p["data"]["tabId"] == "t-zero"
        })
        .expect("TAB_STATUS emitted");
    assert_eq!(status_pushed["data"]["status"], "error");
    assert_eq!(status_pushed["data"]["code"], "needs_account");
    assert_eq!(status_pushed["data"]["needsAccount"], true);

    // Once the user explicitly registers an account and binds it to the tab via `setTabSelection`,
    // `needs_account` clears and `startTab` proceeds normally!
    let acct = empty_reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Google),
            label: "Gemini".into(),
            api_key: "AIzaSyZeroAccountUnlockTest12345".into(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let bound = main
        .call(
            "setTabSelection",
            json!({
                "win": 1,
                "tab": "t-zero",
                "accountId": acct.id,
                "modelId": "gemini-2.5-pro",
            }),
        )
        .await;
    assert_eq!(bound, true);

    let started_after = main.call("startTab", json!({"tab": "t-zero"})).await;
    assert_eq!(started_after, true);
    assert_eq!(main.asked.iter().filter(|(q, _)| q == "start").count(), 1);
}

#[tokio::test]
async fn restore_and_seed_preserve_account_id_model_and_sub_provider() {
    let mut main = Main::start(json!({})).await;
    let openrouter = json!({"kind": "direct_api", "provider": "open_router"});

    // 1. Seeded tab preserves accountId, model (alias for modelId), subProvider, and resumeHandle.
    main.call(
        "seed",
        json!({
            "tabs": [{
                "tab": "t-seeded",
                "win": 1,
                "kind": "agent",
                "status": "asleep",
                "backend": openrouter,
                "accountId": "acc_seeded_1",
                "model": "anthropic/claude-sonnet-4.6",
                "subProvider": "anthropic",
                "resumeHandle": {
                    "backend": openrouter,
                    "nativeId": "direct:seeded-1",
                    "cwd": "/repo"
                }
            }]
        }),
    )
    .await;
    let seeded_layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(seeded_layout["tabs"][0]["accountId"], "acc_seeded_1");
    assert_eq!(
        seeded_layout["tabs"][0]["modelId"],
        "anthropic/claude-sonnet-4.6"
    );
    assert_eq!(seeded_layout["tabs"][0]["subProvider"], "anthropic");
    assert_eq!(
        seeded_layout["tabs"][0]["resumeHandle"]["nativeId"],
        "direct:seeded-1"
    );

    // 2. Restored window tab preserves accountId, modelId/model, and subProvider cleanly.
    main.call(
        "restoreLayout",
        json!({
            "win": 2,
            "layout": {
                "version": 1,
                "activeIndex": 0,
                "tabs": [{
                    "cwd": "/repo2",
                    "kind": "agent",
                    "backend": openrouter,
                    "accountId": "acc_restored_2",
                    "model": "openai/gpt-5.4",
                    "subProvider": "openai",
                    "role": "obsolete-role"
                }]
            }
        }),
    )
    .await;
    let (_, spawn) = main
        .asked
        .iter()
        .rev()
        .find(|(q, item)| q == "spawn" && item["win"] == 2)
        .unwrap();
    assert_eq!(
        spawn["restoredAccount"],
        json!({
            "accountId":"acc_restored_2","model":"openai/gpt-5.4","subProvider":"openai",
        })
    );
    let restored_layout = main.call("tabLayoutForWindow", json!({"win": 2})).await;
    assert_eq!(restored_layout["tabs"][0]["accountId"], "acc_restored_2");
    assert_eq!(restored_layout["tabs"][0]["modelId"], "openai/gpt-5.4");
    assert_eq!(restored_layout["tabs"][0]["subProvider"], "openai");
}

#[tokio::test]
async fn codex_r8_set_tab_backend_validates_target_account_before_replacing_lane() {
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let anthropic_acct = reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
            label: "Anthropic Work".to_owned(),
            api_key: "sk-ant-r8-pool-123456".to_owned(),
            custom_base_url: None,
        })
        .account
        .unwrap();
    let openai_acct = reg
        .add_api(crate::accounts::AddApiRequest {
            backend: crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::OpenAi),
            label: "OpenAI Work".to_owned(),
            api_key: "sk-openai-r8-pool-123456".to_owned(),
            custom_base_url: None,
        })
        .account
        .unwrap();

    let mut main = Main::start(json!({
        "accountsDir": profile.path().to_string_lossy(),
    }))
    .await;

    let anthropic = json!({"kind": "direct_api", "provider": "anthropic"});
    let openai = json!({"kind": "direct_api", "provider": "open_ai"});
    let codex = json!({"kind": "provider_cli", "provider": "codex"});

    main.call(
        "seed",
        json!({
            "tabs": [{
                "tab": "t-r8-backend",
                "win": 1,
                "kind": "agent",
                "status": "ready",
                "backend": anthropic,
                "accountId": anthropic_acct.id,
                "model": "claude-sonnet-4-6",
            }]
        }),
    )
    .await;

    // 1. Switching to `codex` (which has NO registered enabled account) MUST fail BEFORE calling
    //    `switchBackend` and MUST leave the existing tab on Anthropic intact!
    let missing_reply = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabBackend",
                "params": {"win": 1, "tab": "t-r8-backend", "backend": codex}
            }),
        )
        .await;
    assert_eq!(missing_reply["ok"], false);
    assert_eq!(missing_reply["error"]["code"], "no_account_for_backend");
    assert_eq!(
        main.asked
            .iter()
            .filter(|(q, _)| q == "switchBackend")
            .count(),
        0,
        "must reject BEFORE asking Main to dispose/replace the existing lane"
    );

    // 2. Switching to `open_ai` (which HAS an enabled account) MUST bind `openai_acct.id`
    //    atomically (NEVER clearing `accountId` to None)!
    main.answer = Box::new(|q, item| {
        if q == "switchBackend" {
            json!(true)
        } else {
            default_answer(q, item)
        }
    });
    let switched = main
        .call(
            "setTabBackend",
            json!({"win": 1, "tab": "t-r8-backend", "backend": openai}),
        )
        .await;
    assert_eq!(switched, true);
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout["tabs"][0]["backend"], openai);
    assert_eq!(layout["tabs"][0]["accountId"], openai_acct.id);

    // 3. R8 P1-11: Disabling `openai_acct` causes `recordTabSelection` for it to fail closed!
    let _ = reg.update(crate::accounts::UpdateAccountRequest {
        id: openai_acct.id.clone(),
        label: None,
        enabled: Some(false),
        custom_base_url: None,
    });
    let recorded_disabled = main
        .call(
            "recordTabSelection",
            json!({
                "win": 1,
                "tab": "t-r8-backend",
                "accountId": openai_acct.id,
                "backend": openai,
                "modelId": "gpt-5.4",
                "failover": true,
            }),
        )
        .await;
    assert_eq!(recorded_disabled, false);

    // 4. R9 P1-4(a): Same-backend `setTabBackend` when currently bound account (`openai_acct`) is
    //    disabled MUST NOT short-circuit as a no-op! With no other enabled OpenAI account, it MUST
    //    fail `no_account_for_backend`.
    let same_backend_disabled = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabBackend",
                "params": {"win": 1, "tab": "t-r8-backend", "backend": openai}
            }),
        )
        .await;
    assert_eq!(same_backend_disabled["ok"], false);
    assert_eq!(
        same_backend_disabled["error"]["code"],
        "no_account_for_backend"
    );

    // 5. R9 P1-4(b): If a target account is disabled WHILE `ask("switchBackend")` is awaiting Main,
    //    `setTabBackend` MUST re-validate before committing, roll back Main (`rollback: true`), and
    //    return `account_disabled`!
    let reg_for_answer = std::sync::Arc::clone(&reg);
    let anthropic_id = anthropic_acct.id.clone();
    main.answer = Box::new(move |q, item| {
        if q == "switchBackend" && item.get("rollback").and_then(Value::as_bool) != Some(true) {
            let _ = reg_for_answer.update(crate::accounts::UpdateAccountRequest {
                id: anthropic_id.clone(),
                label: None,
                enabled: Some(false),
                custom_base_url: None,
            });
            json!(true)
        } else if q == "switchBackend" {
            json!(true)
        } else {
            default_answer(q, item)
        }
    });
    let disabled_mid_flight = main
        .exchange(
            "hub.call",
            json!({
                "to": main.instance,
                "method": "setTabBackend",
                "params": {"win": 1, "tab": "t-r8-backend", "backend": anthropic}
            }),
        )
        .await;
    assert_eq!(disabled_mid_flight["ok"], false);
    assert_eq!(disabled_mid_flight["error"]["code"], "account_disabled");
    assert!(
        main.asked.iter().any(|(q, item)| {
            q == "switchBackend" && item.get("rollback").and_then(Value::as_bool) == Some(true)
        }),
        "must roll back Main sidecar when target account is disabled while switchBackend is in flight"
    );

    // 6. R10 P1-6: During a rollback ask (`switchBackend` with `rollback: true`), `switching_backend`
    //    MUST remain held so a concurrent selection cannot interleave before rollback completes!
    //    Re-enable `anthropic_acct` and verify `switchGen` is stamped on the rollback payload.
    assert!(
        main.asked.iter().any(|(q, item)| {
            q == "switchBackend"
                && item.get("rollback").and_then(Value::as_bool) == Some(true)
                && item.get("switchGen").and_then(Value::as_u64).is_some()
        }),
        "R10 P1-6: rollback payload must carry monotonic switchGen"
    );

    // 7. R10 P1-5: `recordTabSelection` with `rollback: true` and `accountId: null, modelId: null`
    //    cleanly restores an empty/unbound `needs_account` pool state instead of leaving a failed
    //    initial account bound in the pool!
    let cleared = main
        .call(
            "recordTabSelection",
            json!({
                "win": 1,
                "tab": "t-r8-backend",
                "accountId": null,
                "backend": null,
                "modelId": null,
                "subProvider": null,
                "rollback": true,
            }),
        )
        .await;
    assert_eq!(cleared, true);
    let empty_layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert!(
        empty_layout["tabs"][0].get("accountId").is_none()
            || empty_layout["tabs"][0]["accountId"].is_null(),
        "R10 P1-5: empty rollback must clear accountId in pool, got: {}",
        empty_layout["tabs"][0]
    );
}

#[tokio::test]
async fn codex_r11_failover_record_cannot_bypass_a_held_switch_reservation() {
    // R11 P1-8: While `setTabSelection` holds `switching_backend` (Main is switching A -> B), a late
    // failover `recordTabSelection` to another account (C) must be refused instead of overwriting the
    // reserved entry.
    let profile = tempfile::tempdir().unwrap();
    let reg = crate::accounts::registry_for_dir(profile.path());
    let add = |backend, label: &str, key: &str| {
        reg.add_api(crate::accounts::AddApiRequest {
            backend,
            label: label.into(),
            api_key: key.into(),
            custom_base_url: None,
        })
        .account
        .unwrap()
    };
    let acct_a = add(
        crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
        "Anthropic A",
        "sk-ant-pool-test-r11-a-123456",
    );
    let acct_b = add(
        crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Google),
        "Google B",
        "AIzaSyPoolTestGoogleR11B123456",
    );
    let acct_c = add(
        crate::agent::BackendId::DirectApi(crate::agent::DirectApiProvider::Anthropic),
        "Anthropic C",
        "sk-ant-pool-test-r11-c-123456",
    );
    let mut main = Main::start(json!({"accountsDir": profile.path().to_string_lossy()})).await;
    let anthropic = json!({"kind": "direct_api", "provider": "anthropic"});
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-r11", "kind": "agent", "fresh": true,
               "backend": anthropic, "accountId": acct_a.id, "modelId": "claude-sonnet-4-6"}),
    )
    .await;

    // Start A -> B and stop at Main's `switchBackend` ask without answering it.
    main.next += 1;
    let switch_id = main.next;
    let line = json!({"id": switch_id, "method": "hub.call", "params": {"to": main.instance,
        "method": "setTabSelection", "params": {"win": 1, "tab": "t-r11", "accountId": acct_b.id,
        "modelId": "gemini-2.5-pro", "now": 1_000}}})
    .to_string()
        + "\n";
    main.write.write_all(line.as_bytes()).await.unwrap();
    let ask = loop {
        let mut line = String::new();
        assert!(main.lines.read_line(&mut line).await.unwrap() > 0);
        let frame: Value = serde_json::from_str(&line).unwrap();
        if frame["event"] == "hub.out"
            && let Some(ask) = frame["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["k"] == "ask" && item["q"] == "switchBackend")
        {
            break ask["ask"].clone();
        }
    };

    let failover = main
        .call(
            "recordTabSelection",
            json!({"win": 1, "tab": "t-r11", "accountId": acct_c.id, "backend": anthropic,
                   "modelId": "claude-opus-4-6", "failover": true, "preserveResumeHandle": true}),
        )
        .await;
    assert_eq!(
        failover, false,
        "failover must not commit through a held switch reservation"
    );

    main.next += 1;
    let reply =
        json!({"id": main.next, "method": "hub.answer", "params": {"ask": ask, "value": true}})
            .to_string()
            + "\n";
    main.write.write_all(reply.as_bytes()).await.unwrap();
    let switched = loop {
        let mut line = String::new();
        assert!(main.lines.read_line(&mut line).await.unwrap() > 0);
        let frame: Value = serde_json::from_str(&line).unwrap();
        if frame["id"] == switch_id {
            break frame;
        }
        for item in frame["data"]["items"].as_array().into_iter().flatten() {
            if item["k"] == "ask" {
                let value = default_answer(item["q"].as_str().unwrap(), item);
                main.next += 1;
                let reply = json!({"id": main.next, "method": "hub.answer",
                                   "params": {"ask": item["ask"], "value": value}})
                .to_string()
                    + "\n";
                main.write.write_all(reply.as_bytes()).await.unwrap();
            }
        }
    };
    assert_eq!(switched["result"], true, "{switched}");
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout["tabs"][0]["accountId"], acct_b.id);
    assert_eq!(layout["tabs"][0]["modelId"], "gemini-2.5-pro");
}
#[tokio::test]
async fn release_tab_rejects_busy_turn_or_compaction_atomically_when_reject_if_busy_is_set() {
    let mut main = Main::start(json!({})).await;
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-busy", "kind": "agent", "fresh": true}),
    )
    .await;

    // Active turn: an idle-only tab:close release refuses and keeps the tab alive.
    main.call(
        "feed",
        json!({"tab": "t-busy", "event": "events", "payload": [{"type": "agent_start"}]}),
    )
    .await;
    assert!(!main.release_if_idle("t-busy").await);
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(layout["tabs"].as_array().map(Vec::len), Some(1));

    // Active compaction (even after agent_end): an idle-only tab:close release still refuses.
    main.call(
        "feed",
        json!({"tab": "t-busy", "event": "events", "payload": [
            {"type": "agent_end", "messages": [], "isTerminal": true},
            {"type": "auto_compaction_start"}
        ]}),
    )
    .await;
    assert!(!main.release_if_idle("t-busy").await);

    // Once compaction ends and the tab is idle, an idle-only tab:close release succeeds.
    main.call(
        "feed",
        json!({"tab": "t-busy", "event": "events", "payload": [{"type": "auto_compaction_end"}]}),
    )
    .await;
    assert!(main.release_if_idle("t-busy").await);
    let layout = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert!(layout.is_null());
}

#[cfg(unix)]
#[tokio::test]
async fn canonical_owner_lookup_blocks_closing_a_live_running_session_via_symlink_alias() {
    let dir = tempfile::tempdir().unwrap();
    let real_dir = dir.path().join("real");
    let alias_dir = dir.path().join("alias");
    std::fs::create_dir_all(&real_dir).unwrap();
    std::os::unix::fs::symlink(&real_dir, &alias_dir).unwrap();
    let real_file = real_dir.join("chat.jsonl");
    std::fs::write(&real_file, "{}\n").unwrap();
    let alias_path = alias_dir.join("chat.jsonl").to_string_lossy().into_owned();
    let canonical_path = std::fs::canonicalize(&real_file)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_ne!(alias_path, canonical_path);

    let mut main = Main::start(json!({})).await;
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-alias", "kind": "agent", "sessionPath": alias_path}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-alias", "event": "events", "payload": [{"type": "agent_start"}]}),
    )
    .await;

    // Querying via canonical path matches the owner registered under the symlink alias.
    assert_eq!(
        main.call("sessionRunning", json!({"path": canonical_path}))
            .await,
        true
    );
    assert_eq!(
        main.call("sessionOwner", json!({"path": canonical_path}))
            .await["tabId"],
        "t-alias"
    );
    assert_eq!(
        main.call("viewTarget", json!({"path": canonical_path}))
            .await,
        "t-alias"
    );
    main.call(
        "closeSessionTab",
        json!({"token": 1, "path": canonical_path}),
    )
    .await;
    let settled = main
        .items
        .iter()
        .find(|item| item["k"] == "settle" && item["token"] == 1)
        .expect("closeSessionTab settled");
    assert_eq!(settled["ok"], true);
    assert_eq!(settled["value"], false);
}

/// Every open looks for the session's owner three times on the pool's one thread. It read the disk for every tab each
/// time, so an open took longer with each tab held (#1009).
#[cfg(unix)]
#[test]
fn a_lookup_reads_an_owners_file_from_the_disk_once() {
    let dir = tempfile::tempdir().unwrap();
    let (real, alias) = (dir.path().join("real"), dir.path().join("alias"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    std::fs::write(real.join("chat.jsonl"), "{}\n").unwrap();
    let held = alias.join("chat.jsonl").to_string_lossy().into_owned();
    let other = real.join("chat.jsonl").to_string_lossy().into_owned();
    let mut pool = super::state::Pool::default();
    pool.own_session(held.clone(), "t".into(), 1);
    let owner = |pool: &super::state::Pool| {
        pool.find_owner(None, &other)
            .map(|(_, owner)| owner.tab_id.clone())
    };
    assert_eq!(owner(&pool).as_deref(), Some("t"));
    // With the link gone a second read of the disk could no longer tell the two spellings are one file, also after the
    // tab said its file again.
    std::fs::remove_file(&alias).unwrap();
    assert_eq!(owner(&pool).as_deref(), Some("t"));
    pool.own_session(held, "t".into(), 1);
    assert_eq!(owner(&pool).as_deref(), Some("t"));
    // An id is no path: it names its own session only.
    pool.own_session("chat.jsonl".into(), "id".into(), 1);
    assert!(pool.find_owner(None, "./chat.jsonl").is_none());
}

/// A tab found by its own spelling only never had its links resolved, so once the link was gone the file it led to had
/// no owner. A file its tab says before it is written is still followed once it is.
#[cfg(unix)]
#[test]
fn an_owner_found_by_its_own_name_only_still_owns_the_file_after_its_link_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let mut pool = super::state::Pool::default();
    for (name, written_first) in [("early", true), ("late", false)] {
        let (alias, file) = (dir.path().join(name), real.join(format!("{name}.jsonl")));
        let held = alias.join(format!("{name}.jsonl"));
        let held = held.to_string_lossy().into_owned();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        if written_first {
            std::fs::write(&file, "{}\n").unwrap();
        }
        pool.own_session(held.clone(), name.into(), 1);
        assert!(pool.find_owner(None, &held).is_some());
        std::fs::write(&file, "{}\n").unwrap();
        std::fs::remove_file(&alias).unwrap();
        let found = pool.find_owner(None, &file.to_string_lossy());
        assert_eq!(found.map(|(_, owner)| owner.tab_id.as_str()), Some(name));
    }
}

/// A link in an owned path that leads to another folder once the tab says its file again: the tab owns the file it leads
/// to, and the one it left has no owner.
#[cfg(unix)]
#[test]
fn an_owner_said_again_follows_its_link_to_another_file() {
    let dir = tempfile::tempdir().unwrap();
    let alias = dir.path().join("alias");
    let files = ["a", "b"].map(|name| {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("chat.jsonl"), "{}\n").unwrap();
        folder.join("chat.jsonl").to_string_lossy().into_owned()
    });
    let held = alias.join("chat.jsonl").to_string_lossy().into_owned();
    let mut pool = super::state::Pool::default();
    let owned = |pool: &super::state::Pool| {
        files
            .each_ref()
            .map(|file| pool.find_owner(None, file).is_some())
    };
    std::os::unix::fs::symlink(dir.path().join("a"), &alias).unwrap();
    pool.own_session(held.clone(), "t".into(), 1);
    assert_eq!(owned(&pool), [true, false]);
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(dir.path().join("b"), &alias).unwrap();
    pool.own_session(held, "t".into(), 1);
    assert_eq!(owned(&pool), [false, true]);
}

#[tokio::test]
async fn pending_prompt_start_blocks_reject_if_busy_release_and_session_close_before_agent_start() {
    let mut main = Main::start(json!({})).await;
    main.call(
        "acquire",
        json!({"cwd": "/repo", "win": 1, "tab": "t-submit", "kind": "agent", "sessionPath": "/s/submit.jsonl"}),
    )
    .await;

    // Prompt submitted, awaiting agent_start: reject_close_busy blocks close/delete while real busy() stays false.
    let token1 = main
        .call("pendingStart", json!({"tab": "t-submit", "active": true}))
        .await
        .as_u64()
        .expect("token 1");
    assert_eq!(
        main.call("tabFacts", json!({"tab": "t-submit"})).await["busy"],
        false
    );
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        true
    );
    assert!(!main.release_if_idle("t-submit").await);
    // closeSessionTab must also respect pending_starts tokens during delete teardown (P1-2).
    main.call(
        "closeSessionTab",
        json!({"token": 101, "path": "/s/submit.jsonl"}),
    )
    .await;
    let blocked_close = main
        .items
        .iter()
        .find(|item| item["k"] == "settle" && item["token"] == 101)
        .expect("closeSessionTab settled while pending");
    assert_eq!(blocked_close["ok"], true);
    assert_eq!(blocked_close["value"], false);

    // Sidecar transitioning through starting -> ready while token1 is still preparing preserves token1.
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "status", "payload": {"status": "starting"}}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "status", "payload": {"status": "ready"}}),
    )
    .await;
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        true
    );

    // Dispatch token1 and open a sibling preparing token: agent_start clears ONLY dispatched token1.
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "dispatch": true, "token": token1})
        )
        .await,
        true
    );
    let sibling_prep = main
        .call("pendingStart", json!({"tab": "t-submit", "active": true}))
        .await
        .as_u64()
        .expect("sibling prep token");

    // agent_start still fires the real idle -> busy notification transition (onRunningChange + announce busy).
    let running_before = main.asks("onRunningChange");
    let busy_before = main
        .asked
        .iter()
        .filter(|(q, a)| {
            q == "announce"
                && a["activity"]["type"] == "busy"
                && a["activity"]["tabId"] == "t-submit"
        })
        .count();
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "events", "payload": [{"type": "agent_start"}]}),
    )
    .await;
    assert_eq!(
        main.call("tabFacts", json!({"tab": "t-submit"})).await["busy"],
        true
    );
    assert!(
        main.asks("onRunningChange") > running_before,
        "agent_start must notify onRunningChange"
    );
    assert_eq!(
        main.asked
            .iter()
            .filter(|(q, a)| {
                q == "announce"
                    && a["activity"]["type"] == "busy"
                    && a["activity"]["tabId"] == "t-submit"
            })
            .count(),
        busy_before + 1,
        "agent_start must announce busy transition"
    );

    // Finish first turn: sibling_prep (never dispatched) must STILL block close until cancelled/dispatched!
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "events", "payload": [{"type": "agent_end", "messages": []}]}),
    )
    .await;
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        true
    );
    assert_eq!(
        main.call("tabFacts", json!({"tab":"t-submit"})).await["busy"],
        false
    );
    // Stale cancel for token1 must not clear sibling_prep.
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "active": false, "token": token1})
        )
        .await,
        false
    );
    assert!(!main.release_if_idle("t-submit").await);

    // Cancelling sibling_prep releases it so sessionRunning becomes false.
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "active": false, "token": sibling_prep})
        )
        .await,
        true
    );
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        false
    );

    // Deferred prompt_result with agentInvoked: false (promptNoAgent) clears ONLY a dispatched
    // token whose bound request id exactly matches — never removing another dispatched prompt or
    // falling back on missing/unmatched ids.
    let dispatched_first = main
        .call("pendingStart", json!({"tab": "t-submit", "active": true}))
        .await
        .as_u64()
        .expect("dispatched first token");
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "dispatch": true, "token": dispatched_first, "requestId": "gui-m-10"})
        )
        .await,
        true
    );
    let dispatched_second = main
        .call("pendingStart", json!({"tab": "t-submit", "active": true}))
        .await
        .as_u64()
        .expect("dispatched second token");
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "dispatch": true, "token": dispatched_second, "requestId": "gui-m-11"})
        )
        .await,
        true
    );
    // Deliver B's early promptNoAgent (gui-m-11) plus an id-less and an unmatched promptNoAgent:
    // ONLY dispatched_second is cleared; dispatched_first (gui-m-10) stays protected!
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "promptNoAgent", "payload": {"id": "gui-m-11"}}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "promptNoAgent", "payload": null}),
    )
    .await;
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "promptNoAgent", "payload": {"id": "gui-m-unmatched"}}),
    )
    .await;
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "active": false, "token": dispatched_second})
        )
        .await,
        false
    );
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        true
    );
    assert!(!main.release_if_idle("t-submit").await);
    // Exact match for gui-m-10 clears dispatched_first while still preserving a preparing sibling.
    let sibling_still_preparing = main
        .call("pendingStart", json!({"tab": "t-submit", "active": true}))
        .await
        .as_u64()
        .expect("sibling still preparing");
    main.call(
        "feed",
        json!({"tab": "t-submit", "event": "promptNoAgent", "payload": {"id": "gui-m-10"}}),
    )
    .await;
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "active": false, "token": dispatched_first})
        )
        .await,
        false
    );
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        true
    );
    // Cancel sibling_still_preparing -> now idle and closeable.
    assert_eq!(
        main.call(
            "pendingStart",
            json!({"tab": "t-submit", "active": false, "token": sibling_still_preparing})
        )
        .await,
        true
    );
    assert_eq!(
        main.call("sessionRunning", json!({"path": "/s/submit.jsonl"}))
            .await,
        false
    );
    assert!(main.release_if_idle("t-submit").await);
}

/// A held Provider CLI tab bound to the account its handle records as its owner keeps that thread; bound to another
/// account it loses it (the CLI thread lives in the owner's own home).
#[tokio::test]
async fn a_held_cli_tab_keeps_its_thread_only_on_the_account_that_owns_it() {
    let mut main = Main::start(json!({})).await;
    let codex = json!({"kind": "provider_cli", "provider": "codex"});
    // Each tab in its own window: the layout of window `win` is that tab's alone.
    for (win, account) in [(1, "acct-b"), (2, "acct-a")] {
        let tab = format!("t-{win}");
        main.call(
            "seed",
            json!({"tabs": [{
                "tab": tab, "win": win, "kind": "agent", "status": "waiting", "backend": codex,
                "resumeHandle": {"backend": codex, "nativeId": "thread-1", "cwd": "/repo",
                                 "metadata": {"accountId": "acct-b"}}
            }]}),
        )
        .await;
        let recorded = main
            .call(
                "recordTabSelection",
                json!({"win": win, "tab": tab, "accountId": account, "backend": codex,
                       "modelId": "gpt-5.4", "subProvider": null, "preserveResumeHandle": true}),
            )
            .await;
        assert_eq!(recorded, true);
    }
    let own = main.call("tabLayoutForWindow", json!({"win": 1})).await;
    assert_eq!(
        own["tabs"][0]["resumeHandle"]["nativeId"], "thread-1",
        "{own}"
    );
    let other = main.call("tabLayoutForWindow", json!({"win": 2})).await;
    assert!(other["tabs"][0]["resumeHandle"].is_null(), "{other}");
}

/// C5: a routed lane's frames reach the pool on the hub thread in the lane's order. The pool batches the agent events
/// and sends them to the windows wired to the tab before the answer that follows them; main gets every frame but the
/// streaming updates, and the answer's `pushed` counts the batch.
#[tokio::test]
async fn a_lane_frames_go_to_its_windows_before_the_answer_and_main_reads_the_projection() {
    let mut main = Main::start(json!({
        "layoutVersion": 1, "maxFormerTabIds": 8, "stopSessionWaitMs": 60_000,
        "channels": {"EVENTS_BATCH": "rpc:events-batch", "SIDECAR_STATUS": "rpc:sidecar-status",
                     "PROMPT_RESULT": "rpc:prompt-result", "TAB_STATUS": "rpc:tab-status"},
        "frames": {"subagent": ["subagent_event"],
                   "forward": {"prompt_result": "PROMPT_RESULT"}},
    }))
    .await;
    main.answer = Box::new(|q, item| match q {
        "spawn" => json!({"status": "starting", "lane": "lane-c5", "botChatId": "bot-1"}),
        _ => default_answer(q, item),
    });
    main.acquire("a", 1, None, false).await;
    let (events, _keep, mut frames) = crate::server::Events::capture();
    let frame = |value: Value| Some(value.to_string().into_bytes());
    let update = json!({"type": "message_update", "message": {"role": "assistant", "timestamp": 1, "content": [{"type": "text", "text": "hi"}]},
                        "assistantMessageEvent": {"type": "text_delta", "contentIndex": 0, "delta": "hi"}});
    crate::pool::route("lane-c5");
    let steps: Vec<(&str, Value, Option<Vec<u8>>)> = vec![
        (
            "sidecar.frame",
            json!({"tab": "lane-c5"}),
            frame(json!({"type": "agent_start"})),
        ),
        (
            "sidecar.frame",
            json!({"tab": "lane-c5"}),
            frame(update.clone()),
        ),
        (
            "sidecar.answer",
            json!({"tab": "lane-c5", "seq": 3, "pushed": 0}),
            None,
        ),
        (
            "sidecar.frame",
            json!({"tab": "lane-c5"}),
            frame(json!({"type": "prompt_result", "id": "p"})),
        ),
    ];
    for (name, data, bin) in steps {
        let events = events.clone();
        let agent = name == "sidecar.frame"
            && !bin
                .as_deref()
                .unwrap()
                .starts_with(br#"{"type":"prompt_result""#);
        crate::hub::post(move || {
            crate::pool::lane_event("lane-c5", name, data, bin, agent, &events)
        });
    }
    main.request("hub.sync", json!({})).await;
    let batches = main.sends("EVENTS_BATCH");
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].0, vec![1]);
    assert_eq!(batches[0].1["payload"][0]["type"], "agent_start");
    // The first update of a message stays whole for a window that just started showing the tab.
    assert_eq!(batches[0].1["payload"][1], update);
    assert_eq!(main.sends("PROMPT_RESULT")[0].1["payload"]["id"], "p");
    let at = |k: &str| {
        main.items
            .iter()
            .position(|item| item["k"] == "send" && item["channel"] == k)
    };
    assert!(at("EVENTS_BATCH") < at("PROMPT_RESULT"));
    // The bot chat main named rides on the tab's status.
    let status = main.call("tabsForWindow", json!({"win": 1})).await;
    assert_eq!(status[0]["botChatId"], "bot-1");
    let mut told = Vec::new();
    let mut bins = Vec::new();
    while let Ok(frame) = frames.try_recv() {
        let (head, bin) = frame.parts();
        let head: Value = serde_json::from_slice(head).unwrap();
        told.push(head);
        bins.push(bin.map(|bin| serde_json::from_slice::<Value>(bin).unwrap()));
    }
    let names: Vec<&str> = told
        .iter()
        .map(|head| head["event"].as_str().unwrap())
        .collect();
    // The batch went to main as one event, without the streaming update, before the answer that closed it.
    assert_eq!(names, ["sidecar.events", "sidecar.answer", "sidecar.frame"]);
    assert_eq!(told[0]["data"]["pooled"], true);
    assert_eq!(bins[0], Some(json!([{"type": "agent_start"}])));
    assert!(told[1]["data"]["pushed"].as_u64().is_some());
    assert_eq!(told[2]["data"]["pooled"], true);
}

#[tokio::test]
async fn tab_close_and_backend_plans_are_judged_by_the_core_pool() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, true).await;
    main.acquire("b", 1, None, true).await;
    main.call("attachViewer", json!({"win": 2, "tab": "a"}))
        .await;
    let instance = main.instance;
    let close = |win, tab: &str, expected, guard| {
        super::ipc_close_tab(
            Some(instance),
            win,
            tab.to_owned(),
            expected,
            guard,
            false,
            super::Only::Any,
        )
    };
    use super::TabClose::{Left, Refused, Released};

    assert_eq!(main.serve(close(2, "b", None, None)).await, Refused);
    assert_eq!(main.serve(close(1, "nope", None, None)).await, Refused);
    let turn = json!({"pool": 0, "entry": 0, "turn": 0});
    assert_eq!(
        main.serve(close(2, "a", Some(turn.clone()), None)).await,
        Refused
    );
    assert_eq!(
        main.serve(close(1, "a", Some(json!("x")), None)).await,
        Refused
    );
    assert_eq!(main.serve(close(1, "a", Some(turn), None)).await, Refused);
    assert_eq!(main.serve(close(2, "a", None, None)).await, Left);
    assert_eq!(
        main.call("windowsShowingTab", json!({"tab": "a"})).await,
        json!([1])
    );
    assert_eq!(
        main.serve(close(1, "a", None, Some(json!({"host": "x"}))))
            .await,
        Refused
    );
    let unhosted = json!({"host": u64::MAX, "device": "phone"});
    assert_eq!(
        main.serve(close(1, "a", None, Some(unhosted))).await,
        Released
    );
    assert_eq!(main.serve(close(1, "a", None, None)).await, Refused);

    // A backend switch: refused for a tab the window does not show, a no-op on the backend it runs, else main's.
    let omp = crate::agent::BackendId::Omp;
    let codex: crate::agent::BackendId =
        serde_json::from_value(json!({"kind": "provider_cli", "provider": "codex"})).unwrap();
    let backend = |win: i64, tab: &str, backend| {
        crate::pool::ipc_backend_plan(Some(instance), win, tab.to_string(), backend)
    };
    assert_eq!(main.serve(backend(2, "b", codex)).await, Some(false));
    assert_eq!(main.serve(backend(1, "b", omp)).await, Some(true));
    assert_eq!(main.serve(backend(1, "b", codex)).await, None);
    assert!(
        main.asked.iter().all(|(q, _)| q != "switchBackend"),
        "a plan never switches"
    );
    // The window hears an agent's close; a pool main never opened has no window to tell.
    let announce = crate::pool::ipc_announce_closed(Some(instance), 1, "a".into());
    main.serve(announce).await;
    crate::pool::ipc_announce_closed(Some(u64::MAX), 1, "a".into())
        .await
        .unwrap();
    // A pool main never opened refuses both.
    assert_eq!(
        super::ipc_close_tab(
            Some(u64::MAX),
            1,
            "b".into(),
            None,
            None,
            false,
            super::Only::Any
        )
        .await
        .unwrap(),
        Refused
    );
    assert_eq!(
        crate::pool::ipc_backend_plan(Some(u64::MAX), 1, "b".into(), codex)
            .await
            .unwrap(),
        Some(false)
    );
}

// ---- an automatic close's turn fence (`ipc_release_tab` with `expected_turn`) ------------------------------------

#[tokio::test]
async fn an_automatic_close_does_not_close_a_later_turn_that_finished_with_the_same_reply() {
    let mut main = Main::start(opts()).await;
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    let end = json!({"type": "agent_end", "messages": [{"role": "assistant", "content": "Done.", "stopReason": "stop"}]});
    main.feed_events("child", json!([{"type": "agent_start"}, end]))
        .await;
    let collected = main.close_turn(1, "child").await;
    assert!(collected["turn"].as_u64().unwrap() > 0);
    assert_eq!(
        main.tab_fact(1, "child", "lastRun").await,
        json!({"id": collected["turn"], "stopReason": "stop", "reply": "Done."})
    );
    assert_eq!(
        main.call("resumeFacts", json!({})).await[0]["lastRun"]["id"],
        collected["turn"]
    );

    main.feed_events("child", json!([{"type": "agent_start"}]))
        .await;
    assert!(!main.release_turn("child", &collected).await);
    main.feed_events("child", json!([end])).await;
    let current = main.close_turn(1, "child").await;
    assert!(current["turn"].as_u64() > collected["turn"].as_u64());
    assert_eq!(
        main.tab_fact(1, "child", "lastRun").await,
        json!({"id": current["turn"], "stopReason": "stop", "reply": "Done."})
    );
    assert!(!main.release_turn("child", &collected).await);
    assert_eq!(main.disposed("child"), 0);
    assert!(main.release_turn("child", &current).await);
    assert_eq!(main.disposed("child"), 1);
}

#[tokio::test]
async fn an_automatic_close_replaces_a_missed_host_turn_and_its_outcome_together() {
    let mut main = Main::start(opts()).await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 1, "tab": "child", "kind": "agent", "device": "host"}),
    )
    .await;
    main.feed_status("child", "ready", Value::Null).await;
    let host = json!({"omp": "first", "turn": 90});
    let outcome = json!({"stopReason": "stop", "reply": "Done."});
    main.feed_events("child", json!([{"type": "agent_start"},
               {"type": "agent_end", "hostTurn": host, "messages": [{"role": "assistant", "content": "Done."}]}]),
    )
    .await;
    let collected = main.close_turn(1, "child").await;
    assert_eq!(collected["host"], host);
    assert!(main.can_release("child", &collected).await);

    main.call(
        "feed",
        json!({"tab": "child", "event": "status", "fromLink": true,
               "payload": {"status": "starting", "failure": null}}),
    )
    .await;
    let reading = json!({"running": false, "turn": false, "hostTurn": {"omp": "first", "turn": 91},
                         "lastRun": outcome});
    main.feed("child", "hostRun", reading.clone()).await;
    main.feed_status("child", "ready", Value::Null).await;
    let current = main.close_turn(1, "child").await;
    assert_eq!(current["host"], reading["hostTurn"]);
    assert!(current["turn"].as_u64() > collected["turn"].as_u64());
    assert_ne!(current["turn"], 91);
    let mut last = outcome.clone();
    last["id"] = current["turn"].clone();
    assert_eq!(main.tab_fact(1, "child", "lastRun").await, last);
    assert_eq!(
        main.call("resumeFacts", json!({})).await[0]["lastRun"]["id"],
        current["turn"]
    );
    main.feed("child", "hostRun", reading.clone()).await;
    assert_eq!(main.close_turn(1, "child").await, current);
    assert!(!main.can_release("child", &collected).await);
    assert!(!main.release_turn("child", &collected).await);
    // Even a matching local number cannot stand in for a different host's observation.
    let mut other_host = current.clone();
    other_host["host"] = host.clone();
    assert!(!main.can_release("child", &other_host).await);
    assert!(main.can_release("child", &current).await);
    main.feed_question("child", "late").await;
    assert!(!main.release_turn("child", &current).await);
    assert_eq!(main.disposed("child"), 0);

    main.feed(
        "child",
        "hostRun",
        json!({"running": false, "turn": false, "hostTurn": {"omp": "first", "turn": 92}}),
    )
    .await;
    assert!(main.tab_fact(1, "child", "lastRun").await.is_null());
    assert!(main.tab_fact(1, "child", "closeTurn").await.is_null());
    let mut replaced = reading.clone();
    replaced["hostTurn"] = json!({"omp": "replacement", "turn": 91});
    main.feed("child", "hostRun", replaced).await;
    let replacement = main.close_turn(1, "child").await;
    assert_eq!(
        replacement["host"],
        json!({"omp": "replacement", "turn": 91})
    );
    assert!(replacement["turn"].as_u64() > current["turn"].as_u64());
    let mut last = outcome;
    last["id"] = replacement["turn"].clone();
    assert_eq!(main.tab_fact(1, "child", "lastRun").await, last);
}

#[tokio::test]
async fn an_automatic_close_uses_only_the_settling_event_s_host_stamp_and_never_after_a_restart() {
    let mut main = Main::start(opts()).await;
    main.call(
        "acquire",
        json!({"cwd": "/work", "win": 1, "tab": "child", "kind": "agent", "device": "host"}),
    )
    .await;
    let zero = json!({"omp": "old", "turn": 0});
    main.feed_status("child", "ready", zero.clone()).await;
    assert_eq!(main.close_turn(1, "child").await["host"], zero);
    let failed = json!({"omp": "old", "turn": 2});
    main.feed_events("child", json!([
            {"type": "agent_start"},
            {"type": "agent_end", "hostTurn": {"omp": "old", "turn": 1}},
            {"type": "agent_start"},
            {"type": "auto_retry_start", "errorMessage": "retry"},
            {"type": "agent_end"},
            {"type": "auto_retry_end", "success": false, "finalError": "failed", "hostTurn": failed},
        ]),
    )
    .await;
    let collected = main.close_turn(1, "child").await;
    assert_eq!(collected["host"], failed);
    assert_eq!(
        main.tab_fact(1, "child", "lastRun").await,
        json!({"id": collected["turn"], "stopReason": "error", "errorMessage": "failed"})
    );
    main.feed_status("child", "ready", zero).await;
    assert_eq!(main.close_turn(1, "child").await, collected);

    let fresh = json!({"omp": "new", "turn": 0});
    main.feed_status("child", "restarting", Value::Null).await;
    main.feed_status("child", "ready", fresh.clone()).await;
    assert!(main.tab_fact(1, "child", "lastRun").await.is_null());
    let mut restarted = collected.clone();
    restarted["turn"] = json!(0);
    restarted["host"] = fresh.clone();
    assert_eq!(main.close_turn(1, "child").await, restarted);
    assert!(!main.can_release("child", &collected).await);
    main.feed_events("child", json!([{"type": "agent_start"}, {"type": "agent_end", "isTerminal": false, "hostTurn": failed}]),
    )
    .await;
    main.feed_status("child", "ready", fresh).await;
    assert!(main.tab_fact(1, "child", "closeTurn").await.is_null());
    assert!(!main.release_turn("child", &collected).await);
}

#[tokio::test]
async fn an_automatic_close_releases_a_dead_worker_by_its_exit_fence() {
    let mut main = Main::start(opts()).await;
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    let initial = main.close_turn(1, "child").await;
    main.feed_events("child", json!([{"type": "agent_start"}]))
        .await;
    main.feed_status("child", "exited", Value::Null).await;
    let exit = main.close_turn(1, "child").await;
    assert!(!main.can_release("child", &initial).await);
    main.call(
        "setScheduledRetry",
        json!({"tab": "child", "retry": {"at": 1_000, "attempt": 1}}),
    )
    .await;
    assert!(!main.can_release("child", &exit).await);
    main.call("setScheduledRetry", json!({"tab": "child", "retry": null}))
        .await;
    main.feed_status("child", "restarting", Value::Null).await;
    assert!(!main.can_release("child", &exit).await);
    main.feed_status("child", "error", Value::Null).await;
    assert!(!main.can_release("child", &exit).await);
    let crashed = main.close_turn(1, "child").await;
    assert!(main.release_turn("child", &crashed).await);
}

#[tokio::test]
async fn an_automatic_close_keeps_a_child_for_a_late_question_compaction_or_continuation() {
    let mut main = Main::start(opts()).await;
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    main.feed_events(
        "child",
        json!([{"type": "agent_start"}, {"type": "agent_end"}]),
    )
    .await;
    let collected = main.close_turn(1, "child").await;
    main.feed_question("child", "question").await;
    assert!(!main.release_turn("child", &collected).await);
    main.feed(
        "child",
        "extensionUi",
        json!({"request": {"type": "extension_ui_request", "id": "cancel", "method": "cancel",
                           "targetId": "question"},
               "kinds": ask_kinds(false)}),
    )
    .await;
    main.feed_events("child", json!([{"type": "auto_compaction_start"}]))
        .await;
    assert!(!main.release_turn("child", &collected).await);
    main.feed_events("child", json!([{"type": "auto_compaction_end"}]))
        .await;
    for (method, on, off) in [
        (
            "setResuming",
            json!({"resuming": true}),
            json!({"resuming": false}),
        ),
        (
            "setAwaitingConnection",
            json!({"awaiting": true}),
            json!({"awaiting": false}),
        ),
        (
            "setScheduledRetry",
            json!({"retry": {"at": 1_000, "attempt": 1}}),
            json!({"retry": null}),
        ),
    ] {
        let mut params = on;
        params["tab"] = json!("child");
        main.call(method, params).await;
        assert!(!main.release_turn("child", &collected).await, "{method}");
        let mut params = off;
        params["tab"] = json!("child");
        main.call(method, params).await;
    }
    main.feed_status("child", "restarting", Value::Null).await;
    assert!(!main.release_turn("child", &collected).await);
    main.feed_status("child", "ready", Value::Null).await;
    // A status notice is no question: it never keeps the child.
    let notice = json!({"type": "extension_ui_request", "id": "index", "method": "setStatus",
                        "statusKey": "index", "statusText": "Indexed"});
    main.feed(
        "child",
        "extensionUi",
        json!({"request": notice, "kinds": ask_kinds(false)}),
    )
    .await;
    main.feed(
        "child",
        "openAsks",
        json!({"requests": [notice], "kinds": [ask_kinds(false)]}),
    )
    .await;
    assert_eq!(main.disposed("child"), 0);
    assert!(main.release_turn("child", &collected).await);
    assert_eq!(main.disposed("child"), 1);
}

#[tokio::test]
async fn an_automatic_close_rejects_a_malformed_fence_and_a_replaced_entry() {
    let mut main = Main::start(opts()).await;
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    let collected = main.close_turn(1, "child").await;
    let invalid_guard = super::ipc_close_tab(
        Some(main.instance),
        1,
        "child".into(),
        Some(collected.clone()),
        Some(json!({"host": "invalid"})),
        false,
        super::Only::Any,
    );
    assert_eq!(main.serve(invalid_guard).await, super::TabClose::Refused);
    let with = |key: &str, value: Value| {
        let mut turn = collected.clone();
        turn[key] = value;
        turn
    };
    for invalid in [
        Value::Null,
        json!({}),
        with("turn", json!("0")),
        json!([collected["pool"], collected["entry"], 0]),
        with("host", Value::Null),
        with("host", json!(["omp", 0])),
        with("host", json!({"omp": "omp", "turn": 0, "unknown": true})),
    ] {
        assert!(!main.can_release("child", &invalid).await, "{invalid}");
        assert!(!main.release_turn("child", &invalid).await, "{invalid}");
    }
    assert!(main.release_turn("child", &collected).await);
    main.acquire("child", 1, None, false).await;
    main.feed_status("child", "ready", Value::Null).await;
    let current = main.close_turn(1, "child").await;
    assert_eq!(current["pool"], collected["pool"]);
    assert_eq!(current["turn"], collected["turn"]);
    assert_ne!(current["entry"], collected["entry"]);
    assert!(!main.release_turn("child", &collected).await);
    // An ordinary close still releases a busy child.
    main.feed_events("child", json!([{"type": "agent_start"}]))
        .await;
    assert_eq!(main.call("releaseTab", json!({"tab": "child"})).await, true);
    assert_eq!(main.disposed("child"), 2);
}

#[tokio::test]
async fn an_automatic_close_can_close_a_restored_sleeping_tab_but_never_reuses_its_zero_turn_fence()
{
    let mut main = Main::start(opts()).await;
    main.answer = Box::new(move |q, item| {
        // A sidecar sleeps until main starts it (`FakeSidecar`).
        if q == "spawn" {
            return json!({"status": "asleep"});
        }
        default_answer(q, item)
    });
    let layout = json!({
        "version": 1, "activeIndex": 1,
        "tabs": [
            {"cwd": "/a", "kind": "agent", "sessionPath": "/s/a.jsonl"},
            {"cwd": "/b", "kind": "agent", "sessionPath": "/s/b.jsonl"},
        ],
    });
    main.call("restoreLayout", json!({"win": 1, "layout": layout}))
        .await;
    assert_eq!(main.tab_fact(1, "t1", "status").await, "asleep");
    let restored = main.close_turn(1, "t1").await;
    assert_eq!(restored["turn"], 0);
    assert!(main.release_turn("t1", &restored).await);
    main.feed_status("t2", "ready", Value::Null).await;
    let before = main.close_turn(1, "t2").await;
    main.feed_events(
        "t2",
        json!([{"type": "agent_start"}, {"type": "agent_end", "isTerminal": false}]),
    )
    .await;
    assert!(!main.release_turn("t2", &before).await);
}

async fn settling(ctx: &super::state::Ctx, tab: &str) {
    ctx.feed(
        tab,
        "settle",
        &json!({"settled":false,"frame":"prompt_result"}),
        false,
    )
    .await
    .unwrap();
    ctx.feed(
        tab,
        "events",
        &json!([{"type":"agent_end","messages":[]}]),
        false,
    )
    .await
    .unwrap();
}

fn settle_lines() -> Vec<Value> {
    timer_events("log")
        .into_iter()
        .filter(|item| item["source"] == "settle-watch")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_tab_settling_past_the_delay_logs_stock_s_state_the_run_and_its_last_settle_frame_once() {
    let ctx = timer_pool().await;
    settling(&ctx, "a").await;
    advance_pool(99).await;
    assert!(settle_lines().is_empty());
    assert!(timer_events("rpc").is_empty());
    advance_pool(1).await;
    let lines = settle_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let details = &lines[0]["details"];
    assert_eq!(lines[0]["message"], "still settling");
    assert_eq!(details["tabId"], "a");
    assert_eq!(details["settlingMs"], 100);
    assert_eq!(details["lastSettleFrame"]["frame"], "prompt_result");
    assert_eq!(details["lastSettleFrame"]["settled"], false);
    assert_eq!(details["lastSettleFrame"]["at"], 1_000);
    assert_eq!(
        details["stock"],
        json!({"isSettled": true, "isStreaming": false, "hasPendingAsyncWork": false, "messageCount": 4,
               "queued": {"steering": 0, "followUp": 1}})
    );
    assert_eq!(details["run"]["running"], true);
    advance_pool(1_000).await;
    assert_eq!(settle_lines(), lines);
    assert_eq!(timer_events("rpc").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_tab_that_settles_in_time_or_goes_away_writes_nothing_and_a_new_stretch_is_watched_afresh()
 {
    let ctx = timer_pool().await;
    settling(&ctx, "a").await;
    settling(&ctx, "b").await;
    advance_pool(70).await;
    ctx.feed(
        "a",
        "settle",
        &json!({"settled":true,"frame":"session_settled"}),
        false,
    )
    .await
    .unwrap();
    assert!(
        ctx.release_tab("b", None, None, false, false)
            .await
            .unwrap()
    );
    ctx.feed("a", "events", &json!([{"type":"agent_start"}]), false)
        .await
        .unwrap();
    settling(&ctx, "a").await;
    advance_pool(99).await;
    assert!(settle_lines().is_empty());
    assert!(timer_events("rpc").is_empty());
    advance_pool(1).await;
    let lines = settle_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["details"]["tabId"], "a");
    assert_eq!(lines[0]["details"]["settlingMs"], 100);
    assert_eq!(timer_events("rpc"), [json!({"k":"rpc","tab":"a"})]);
}

/// Main's `spawnWindow` decisions, now the pool's (`spawnPlan`): an untargeted window restores the first saved one (at
/// its active tab's folder, this computer's startup folder for a paired device's), else starts fresh in Work; an asked
/// folder stays (an empty one is the startup folder); a paired device's tab keeps the startup folder for the window.
#[tokio::test]
async fn a_spawn_plan_restores_the_saved_window_else_starts_fresh_in_work_and_keeps_an_asked_target()
 {
    let mut main = Main::start(opts()).await;
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
    for folder in ["last", "saved", "momo-home"] {
        std::fs::create_dir_all(dir.path().join(folder)).unwrap();
    }
    let prefs = path("prefs.json");
    let saved = json!({"version": 1, "activeIndex": 1, "tabs": [
        {"cwd": path("saved"), "kind": "agent"},
        {"cwd": path("saved"), "kind": "chat"},
    ]});
    std::fs::write(
        &prefs,
        json!({"lastProject": path("last"), "tabLayouts": [saved]}).to_string(),
    )
    .unwrap();
    let inputs = json!({
        "prefs": prefs, "argv": [], "processCwd": "/", "home": path("home"), "momoHome": path("momo-home"),
    });
    let ask = |extra: Value| {
        let mut ask = inputs.clone();
        ask.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        ask
    };
    let plan = main.call("spawnPlan", ask(json!({}))).await;
    assert_eq!(plan["window"], path("saved"), "{plan}");
    assert_eq!(
        plan["layout"]["tabs"].as_array().unwrap().len(),
        2,
        "{plan}"
    );
    assert!(plan.get("tab").is_none());

    let work = main
        .call("spawnPlan", ask(json!({"skipLayout": true})))
        .await;
    let work_dir = momo_base::paths::chats_dir(&dir.path().join("momo-home"));
    assert_eq!(
        work,
        json!({"window": work_dir.to_string_lossy(), "tab": {
            "cwd": work_dir.to_string_lossy(), "kind": "agent", "fresh": true, "placeholder": true,
        }})
    );
    assert!(work_dir.is_dir(), "the Work folder is made for the window");
    // A board page never restores the saved window.
    assert_eq!(
        main.call("spawnPlan", ask(json!({"page": "board"}))).await["tab"]["placeholder"],
        true
    );

    assert_eq!(
        main.call("spawnPlan", ask(json!({"cwd": path("asked")})))
            .await,
        json!({"window": path("asked"), "tab": {
            "cwd": path("asked"), "kind": "agent", "fresh": false, "placeholder": false,
        }})
    );
    let chat = main
        .call(
            "spawnPlan",
            ask(json!({"cwd": "", "kind": "chat", "sessionPath": "/s/chat.jsonl"})),
        )
        .await;
    assert_eq!(
        chat,
        json!({"window": path("last"), "tab": {
            "cwd": path("last"), "kind": "chat", "fresh": false, "placeholder": false,
            "sessionPath": "/s/chat.jsonl",
        }})
    );

    let paired = main
        .call(
            "spawnPlan",
            ask(json!({"cwd": "/host/project", "device": "phone"})),
        )
        .await;
    assert_eq!(
        paired,
        json!({"window": path("last"), "tab": {
            "cwd": "/host/project", "kind": "agent", "fresh": true, "placeholder": false, "device": "phone",
        }})
    );

    // The saved window's active tab runs on a paired device: the window keeps this computer's startup folder.
    let remote = json!({"version": 1, "activeIndex": 0, "tabs": [
        {"cwd": "/host/project", "kind": "agent", "device": "phone", "sessionPath": "/host/s.jsonl"},
    ]});
    crate::prefs::set(&prefs, "tabLayouts", json!([remote])).unwrap();
    let plan = main.call("spawnPlan", ask(json!({}))).await;
    assert_eq!(plan["window"], path("last"), "{plan}");
    assert_eq!(plan["layout"]["tabs"][0]["device"], "phone", "{plan}");
}

fn model_wait_locals(main: &Main) -> Vec<Value> {
    main.items
        .iter()
        .filter(|item| item["k"] == "modelWaitLocal")
        .map(|item| item["counts"].clone())
        .collect()
}

#[tokio::test]
async fn tabs_waiting_on_one_provider_together_are_counted_in_the_core_and_this_computer_s_count_goes_to_main()
 {
    let mut opts = opts();
    // Each request has its own deadline on the hub's clock. Make each due on arrival
    // so the pushes follow the calls deterministically. model_wait.rs tests the delay.
    opts["modelWaitTogetherMs"] = json!(0);
    let mut main = Main::start(opts).await;
    main.acquire("a", 1, None, false).await;
    main.acquire("b", 2, None, false).await;
    let sent = json!([{"type": "model_request", "phase": "sent", "provider": "anthropic"}]);
    main.feed_events("a", sent.clone()).await;
    assert!(main.sends("MODEL_WAIT_TOGETHER").is_empty());
    main.feed_events("b", sent.clone()).await;
    // A tab this computer hosts for a paired device: main hands its batches over.
    main.call(
        "modelWaitObserve",
        json!({"key": "hosted:r", "events": sent}),
    )
    .await;
    assert_eq!(
        main.call("modelWaitLocal", json!({})).await,
        json!({"anthropic": 3})
    );
    assert_eq!(
        model_wait_locals(&main),
        [1, 2, 3].map(|count| json!({"anthropic": count}))
    );
    // The windows hear the pool's tabs; the hosted tab's count is the device's to show.
    let told = main.sends("MODEL_WAIT_TOGETHER");
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!(told[0].1, json!({"tabs": {"a": 2, "b": 2}}));
    assert_eq!(told[1].1, json!({"tabs": {"a": 3, "b": 3}}));
    // a's first output ends its wait, and the hosted tab goes away.
    main.feed_events("a", json!([{"type": "message_update"}]))
        .await;
    main.call("modelWaitForget", json!({"key": "hosted:r"}))
        .await;
    assert_eq!(
        main.call("modelWaitLocal", json!({})).await,
        json!({"anthropic": 1})
    );
    assert_eq!(
        main.sends("MODEL_WAIT_TOGETHER").last().unwrap().1,
        json!({"tabs": {}})
    );
    // b is released: its wait ends with it.
    assert_eq!(main.call("releaseTab", json!({"tab": "b"})).await, true);
    assert_eq!(main.call("modelWaitLocal", json!({})).await, json!({}));
    assert_eq!(model_wait_locals(&main).last(), Some(&json!({})));
}

#[tokio::test]
async fn a_paired_host_s_own_count_stands_for_the_tabs_it_runs() {
    let mut opts = opts();
    opts["modelWaitTogetherMs"] = json!(0);
    let mut main = Main::start(opts).await;
    main.acquire("a", 1, None, false).await;
    main.call("modelWaitHostCounts", json!({"scope": "", "counts": null}))
        .await;
    main.feed_events(
        "a",
        json!([{"type": "model_request", "phase": "sent", "provider": "anthropic"}]),
    )
    .await;
    // One local waiter is no group.
    assert!(main.sends("MODEL_WAIT_TOGETHER").is_empty());
    assert_eq!(
        main.call("modelWaitLocal", json!({})).await,
        json!({"anthropic": 1})
    );
}

#[tokio::test]
async fn one_session_s_mcp_change_reaches_the_pool_s_tabs() {
    let mut main = Main::start(opts()).await;
    main.acquire("a", 1, None, false).await;
    let asked = |main: &Main| {
        main.asked
            .iter()
            .filter(|(q, item)| q == "restartFacts" && item["tab"] == "a")
            .count()
    };
    let told = tokio::spawn(crate::pool::mcp_changed(
        Some(main.instance),
        json!({"names": ["higgsfield"]}),
    ));
    while !told.is_finished() {
        main.request("hub.sync", json!({})).await;
        tokio::task::yield_now().await;
    }
    told.await.unwrap().unwrap();
    // The tab was asked whether it takes the plan now.
    assert_eq!(asked(&main), 1, "{:?}", main.asked);
    // A change that names nothing reaches nobody; without a pool there is nothing to follow.
    crate::pool::mcp_changed(Some(main.instance), json!({"names": []}))
        .await
        .unwrap();
    main.request("hub.sync", json!({})).await;
    assert_eq!(asked(&main), 1);
    crate::pool::mcp_changed(Some(u64::MAX), json!({"names": ["x"]}))
        .await
        .unwrap();
}

#[tokio::test]
async fn account_rotation_reaches_each_local_lane_the_pool_owns_and_the_orchestration_once() {
    let mut main = Main::start(opts()).await;
    let lane = format!("rotation-lane-{}", main.instance);
    let ready =
        json!({"status":"ready", "cwd":"/work", "statusPayload":{"status":"ready","cwd":"/work"}});
    let tab = |id: &str, win: i64, extra: Value| {
        let mut row = ready.clone();
        row["tab"] = json!(id);
        row["win"] = json!(win);
        row["kind"] = json!("agent");
        for (key, value) in extra.as_object().unwrap() {
            row[key] = value.clone();
        }
        row
    };
    main.call(
        "seed",
        json!({"tabs":[
            tab("a", 1, json!({"lane": lane})),
            // A tab whose lane has not opened yet, and a paired host's tab: the core reaches neither.
            tab("b", 1, json!({})),
            tab("remote", 2, json!({"device": "host", "cwd": "/peer"})),
        ]}),
    )
    .await;
    let (task, mut requests) = crate::sidecar::register_test_bridge_lane(&lane);
    super::route(&lane);
    main.request("hub.sync", json!({})).await;

    // Every wait is bounded: a request that never comes fails the test instead of holding the suite.
    async fn heard(
        requests: &mut tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
    ) -> (String, Value) {
        tokio::time::timeout(std::time::Duration::from_secs(10), requests.recv())
            .await
            .expect("the lane heard the mode")
            .expect("the lane is open")
    }
    let user_data = tempfile::tempdir().unwrap();
    let dir = user_data.path().to_str().unwrap().to_owned();
    let answer = super::rotation::account_rotation(
        Some(main.instance),
        json!({"mode": "even", "userData": dir}),
    )
    .await
    .unwrap();
    // Legacy `even` is drain, for the lanes and the orchestration alike.
    assert_eq!(
        answer,
        json!({"mode": "drain", "lanes": [lane], "orchestration": true})
    );
    assert_eq!(
        heard(&mut requests).await,
        ("account_rotation_set".to_owned(), json!({"mode": "drain"}))
    );
    let registry = crate::accounts::registry_for_dir(user_data.path());
    assert_eq!(
        registry
            .orchestration_get()
            .unwrap()
            .config
            .rotation_strategy,
        crate::accounts::RotationStrategy::Drain
    );

    // The same mode again: the lane hears it again (an omp may have restarted), the orchestration is left alone.
    let again = super::rotation::account_rotation(
        Some(main.instance),
        json!({"mode": "drain", "userData": dir}),
    )
    .await
    .unwrap();
    assert_eq!(again["orchestration"], false);
    assert_eq!(heard(&mut requests).await.1, json!({"mode": "drain"}));

    // Without a pool there is no lane to reach.
    let none = super::rotation::account_rotation(
        Some(u64::MAX),
        json!({"mode": "quota", "userData": dir}),
    )
    .await
    .unwrap();
    assert_eq!(none["lanes"], json!([]));
    assert_eq!(none["orchestration"], true);

    // The pool entry still holds the lane's inbox, so the fake lane never sees it close: end it here.
    crate::sidecar::unregister_test_lane(&lane);
    task.abort();
}
