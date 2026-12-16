//! The local terminals as main ran them (was `src/main/terminal/history.test.ts`): a tab's first request brings its
//! session's saved terminals back, checkpoint passes run while terminals live, a quit takes one last pass and keeps
//! every history, and a request that was on its way when its tab closed leaves no terminal (P89).
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::oneshot;

type Reply = Box<dyn Fn(&Value) -> Answer + Send + Sync>;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(&'static str, Value)>>,
    answers: Mutex<HashMap<&'static str, Reply>>,
}

impl Fake {
    fn answer(
        &self,
        method: &'static str,
        reply: impl Fn(&Value) -> Answer + Send + Sync + 'static,
    ) {
        self.answers.relock().insert(method, Box::new(reply));
    }
    fn asked(&self, method: &str) -> Vec<Value> {
        self.calls
            .relock()
            .iter()
            .filter(|(m, _)| *m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }
    fn methods(&self) -> Vec<&'static str> {
        self.calls.relock().iter().map(|(m, _)| *m).collect()
    }
}

struct Shared(Arc<Fake>);

impl Worker for Shared {
    fn request(&self, method: &'static str, params: Value, _timeout: Duration) -> Answer {
        self.0.calls.relock().push((method, params.clone()));
        if let Some(reply) = self.0.answers.relock().get(method) {
            return reply(&params);
        }
        Box::pin(async { Ok(json!([])) })
    }

    /// Recorded and answered as the pseudo-method `history.settle`: settled unless a test's answer says otherwise.
    fn settle(&self, limit: Duration) -> Settled {
        let answer = self.request("history.settle", Value::Null, limit);
        Box::pin(async move { answer.await.is_ok() })
    }
}

static DIRS: AtomicUsize = AtomicUsize::new(0);

fn setup(history: bool) -> (Arc<Fake>, Arc<Terminals>, PathBuf) {
    let fake = Arc::new(Fake::default());
    let terminals = Terminals::new(Arc::new(Shared(fake.clone())));
    let dir = std::env::temp_dir().join(format!(
        "momo-terminals-{}-{}",
        std::process::id(),
        DIRS.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    if history {
        terminals.configure(Some(History {
            user_data: dir.clone(),
            notice: Box::new(|| "Restored after a restart".into()),
        }));
    }
    (fake, terminals, dir)
}

fn local(owner: &str, session: Option<&str>) -> Local {
    Local {
        owner: owner.into(),
        cwd: "/project".into(),
        session: session.map(str::to_owned),
        env: Map::from_iter([("A".to_owned(), json!("1"))]),
        viewer: 3,
    }
}

async fn ask(terminals: &Arc<Terminals>, local: Local, op: Value) -> Value {
    let binding = terminals.bind(&local.owner);
    terminals.request(local, op, binding, 100).await.unwrap()
}

/// Lets what the requests spawned run.
async fn settle() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn brings_a_tab_s_saved_terminals_back_once_before_its_first_request() {
    let (fake, terminals, dir) = setup(true);
    let shell = crate::stock::terminal_shells().await.unwrap()[0]["path"]
        .as_str()
        .unwrap()
        .to_owned();
    momo_base::termhistory::save(
        &dir.join(momo_base::termhistory::FOLDER),
        &[momo_base::termhistory::Record {
            session: "/s/a.jsonl".into(),
            id: "t1".into(),
            order: 1.0,
            cwd: "/project".into(),
            shell: Some(shell.clone()),
            exited: false,
            exit_code: None,
            error: None,
            history: "old".into(),
        }],
    )
    .unwrap();
    let list = json!({"action": "list", "offsets": {}});
    ask(&terminals, local("1:tab", Some("/s/a.jsonl")), list.clone()).await;
    ask(&terminals, local("1:tab", Some("/s/a.jsonl")), list).await;
    let restored = fake.asked("terminal.restore");
    assert_eq!(restored.len(), 1);
    let restore = &restored[0];
    assert_eq!(restore["owner"], "1:tab");
    assert_eq!(restore["session"], "/s/a.jsonl");
    assert_eq!(restore["notice"], "Restored after a restart");
    assert_eq!(restore["env"], json!({"A": "1"}));
    let terminal = &restore["terminals"][0];
    assert_eq!(terminal["id"], "t1");
    assert_eq!(terminal["history"], "old");
    assert_eq!(terminal["shell"]["path"], shell.as_str());
    assert!(terminal.get("session").is_none());
    let methods = fake.methods();
    let at = |m| methods.iter().position(|x| *x == m).unwrap();
    assert!(at("terminal.restore") < at("terminal.pageRequest"));
    let request = &fake.asked("terminal.pageRequest")[0];
    assert_eq!(request["session"], "/s/a.jsonl");
    assert_eq!(request["viewer"], 3);
    assert_eq!(request["now"], 100);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_tab_without_a_session_file_restores_nothing_and_the_quick_terminal_names_none() {
    let (fake, terminals, _) = setup(true);
    ask(
        &terminals,
        local("1:a", Some("")),
        json!({"action": "list"}),
    )
    .await;
    ask(
        &terminals,
        local("1:~scratch", None),
        json!({"action": "list"}),
    )
    .await;
    let asked = fake.asked("terminal.pageRequest");
    assert_eq!(asked[0]["session"], "");
    assert!(asked[1].get("session").is_none());
    assert!(fake.asked("terminal.restore").is_empty());
    assert!(fake.asked("terminal.checkpoints").is_empty());
}

#[tokio::test(start_paused = true)]
async fn asks_for_checkpoints_while_a_session_s_terminals_live_resting_between_passes() {
    let (fake, terminals, dir) = setup(true);
    let passes: Arc<Mutex<Vec<oneshot::Sender<()>>>> = Arc::default();
    let held = passes.clone();
    fake.answer("terminal.checkpoints", move |_| {
        let (tx, rx) = oneshot::channel();
        held.relock().push(tx);
        Box::pin(async move {
            let _ = rx.await;
            Ok(Value::Null)
        })
    });
    ask(
        &terminals,
        local("1:t", Some("/s/a.jsonl")),
        json!({"action": "list"}),
    )
    .await;
    settle().await;
    assert_eq!(
        fake.asked("terminal.checkpoints"),
        vec![json!({"userData": dir, "waitMs": 50_000})]
    );
    passes.relock().remove(0).send(()).unwrap();
    settle().await;
    tokio::time::advance(CHECKPOINT - Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(fake.asked("terminal.checkpoints").len(), 1);
    tokio::time::advance(Duration::from_millis(1)).await;
    settle().await;
    assert_eq!(fake.asked("terminal.checkpoints").len(), 2);
}

#[tokio::test]
async fn a_quit_takes_a_last_pass_over_every_terminal_and_keeps_their_history() {
    let (fake, terminals, dir) = setup(true);
    fake.answer("terminal.checkpoints", |params| {
        let all = params["all"] == true;
        Box::pin(async move {
            if !all {
                std::future::pending::<()>().await;
            }
            Ok(json!([]))
        })
    });
    ask(
        &terminals,
        local("1:q", Some("/s/a.jsonl")),
        json!({"action": "list"}),
    )
    .await;
    settle().await;
    terminals.save_for_quit().await;
    assert_eq!(
        fake.asked("terminal.checkpoints").last().unwrap(),
        &json!({"userData": dir, "all": true})
    );
    terminals.release(|owner| owner == "1:q");
    settle().await;
    assert!(fake.asked("terminal.dispose").is_empty());
    assert!(terminals.owners().is_empty());
}

/// The last pass answers once its checkpoints are handed to the history writer, not written: the quit returns only
/// after the writer has them on disk.
#[tokio::test]
async fn a_quit_returns_only_once_the_last_pass_s_history_is_on_disk() {
    let (fake, terminals, _) = setup(true);
    fake.answer("terminal.checkpoints", |params| {
        let all = params["all"] == true;
        Box::pin(async move {
            if !all {
                std::future::pending::<()>().await;
            }
            Ok(json!([]))
        })
    });
    let (written, on_disk) = oneshot::channel::<()>();
    let on_disk = Arc::new(Mutex::new(Some(on_disk)));
    fake.answer("history.settle", move |_| {
        let on_disk = on_disk.relock().take();
        Box::pin(async move {
            if let Some(on_disk) = on_disk {
                let _ = on_disk.await;
            }
            Ok(json!(true))
        })
    });
    ask(
        &terminals,
        local("1:w", Some("/s/a.jsonl")),
        json!({"action": "list"}),
    )
    .await;
    settle().await;
    let quit = {
        let terminals = terminals.clone();
        tokio::spawn(async move { terminals.save_for_quit().await })
    };
    settle().await;
    assert!(
        !quit.is_finished(),
        "the quit returned before the last pass's history was on disk"
    );
    let methods = fake.methods();
    assert_eq!(
        methods[methods.len() - 2..],
        ["terminal.checkpoints", "history.settle"]
    );
    written.send(()).unwrap();
    quit.await.unwrap();
}

/// A writer that never settles holds the quit no longer than its bound, the last pass's time included.
#[tokio::test(start_paused = true)]
async fn a_quit_waits_for_the_history_writer_no_longer_than_its_bound() {
    let (fake, terminals, _) = setup(true);
    fake.answer("terminal.checkpoints", |params| {
        let all = params["all"] == true;
        Box::pin(async move {
            if all {
                tokio::time::sleep(Duration::from_secs(1)).await;
            } else {
                std::future::pending::<()>().await;
            }
            Ok(json!([]))
        })
    });
    fake.answer("history.settle", |_| {
        Box::pin(async {
            std::future::pending::<()>().await;
            Ok(json!(true))
        })
    });
    ask(
        &terminals,
        local("1:b", Some("/s/a.jsonl")),
        json!({"action": "list"}),
    )
    .await;
    settle().await;
    let started = tokio::time::Instant::now();
    terminals.save_for_quit().await;
    assert_eq!(fake.asked("history.settle").len(), 1);
    assert_eq!(started.elapsed(), QUIT_SAVE);
}

/// With no pass running (the last terminal of a session closed) the quit still waits for the history writer: the
/// removal of that terminal's file may be all it holds.
#[tokio::test]
async fn a_quit_without_a_pass_still_waits_for_the_history_writer() {
    let (fake, terminals, _) = setup(true);
    terminals.save_for_quit().await;
    assert!(fake.asked("terminal.checkpoints").is_empty());
    assert_eq!(fake.asked("history.settle").len(), 1);
    terminals.save_for_quit().await;
    assert_eq!(fake.asked("history.settle").len(), 1, "one quit, one wait");
}

#[tokio::test]
async fn releasing_a_tab_disposes_only_its_bound_owners() {
    let (fake, terminals, _) = setup(false);
    ask(
        &terminals,
        local("1:a", Some("")),
        json!({"action": "list"}),
    )
    .await;
    ask(
        &terminals,
        local("2:b", Some("")),
        json!({"action": "list"}),
    )
    .await;
    terminals.release(|owner| owner.ends_with(":a") || owner.ends_with(":gone"));
    settle().await;
    assert_eq!(
        fake.asked("terminal.dispose"),
        vec![json!({"owner": "1:a"})]
    );
    assert_eq!(terminals.owners(), vec!["2:b".to_owned()]);
}

#[tokio::test]
async fn leaves_no_terminal_of_a_tab_that_closed_while_its_create_was_on_its_way() {
    let (fake, terminals, _) = setup(false);
    let (tx, rx) = oneshot::channel::<Value>();
    let rx = Arc::new(Mutex::new(Some(rx)));
    fake.answer("terminal.pageRequest", move |_| {
        let rx = rx.relock().take().unwrap();
        Box::pin(async move { Ok(rx.await.unwrap()) })
    });
    let create = json!({"action": "create", "cols": 80, "rows": 24});
    let binding = terminals.bind("1:p");
    let reply = {
        let terminals = terminals.clone();
        tokio::spawn(async move {
            terminals
                .request(local("1:p", Some("")), create, binding, 0)
                .await
        })
    };
    settle().await;
    terminals.release(|owner| owner == "1:p");
    tx.send(json!([{"id": "late", "output": "", "offset": 0, "exited": false}]))
        .unwrap();
    assert_eq!(reply.await.unwrap().unwrap(), json!([]));
    settle().await;
    assert_eq!(fake.asked("terminal.dispose").len(), 2);
    // A request after the close is the tab's again (a reopened owner), not refused by the time it started.
    fake.answer("terminal.pageRequest", |_| {
        Box::pin(async { Ok(json!([{"id": "next", "output": "", "offset": 0, "exited": false}])) })
    });
    let rows = ask(
        &terminals,
        local("1:p", Some("")),
        json!({"action": "list"}),
    )
    .await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_request_whose_binding_went_before_it_started_answers_nothing() {
    let (fake, terminals, _) = setup(false);
    let binding = terminals.bind("1:s");
    terminals.release(|owner| owner == "1:s");
    let rows = terminals
        .request(local("1:s", None), json!({"action": "list"}), binding, 0)
        .await
        .unwrap();
    assert_eq!(rows, json!([]));
    assert!(fake.asked("terminal.pageRequest").is_empty());
}
