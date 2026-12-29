//! Tests of the sessions family over a fake main: what `service.test.ts` checks of `momo_sessions`,
//! `momo_session_open`, `momo_session_read`, `momo_session_result` and `momo_session_stop` that only
//! this family decides. The whole `service.test.ts` runs against the core at the cutover (the parity suite).

use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;

use crate::agentctl::journal::system_clock;
use crate::agentctl::service::host::{Caps, HostState};
use crate::agentctl::service::tuning::Tuning;
use crate::agentctl::service::{AgentControl, Files, JournalFile};
use crate::ports::Port;

type Asked = Arc<Mutex<Vec<(String, Value)>>>;
type Reply = Box<dyn Fn(&str, &Value, &Port<HostState>) -> Result<Value, String> + Send>;

/// Plays main: answers each ask with `reply(method, args, port)` and records it. `reply` also sees each tell (its
/// answer is dropped) and may push a snapshot through the port first, as main does before it answers.
fn play_main(
    port: Arc<Port<HostState>>,
    mut lines: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
    reply: Reply,
) -> Asked {
    let asked: Asked = Arc::default();
    let record = asked.clone();
    tokio::spawn(async move {
        while let Ok(Some(line)) = lines.next_line().await {
            let event: Value = serde_json::from_str(&line).unwrap();
            let data = &event["data"];
            let method = data["method"].as_str().unwrap_or("").to_owned();
            let args = data["args"].clone();
            record.lock().unwrap().push((method.clone(), args.clone()));
            let answer = reply(&method, &args, &port);
            if let Some(ask) = data["ask"].as_u64() {
                match answer {
                    Ok(value) => crate::ports::apply_answer(&port, ask, Ok(&value.to_string())),
                    // Main never answers: the app quit while the core waited.
                    Err(message) if message == NO_ANSWER => {}
                    Err(message) => crate::ports::apply_answer(&port, ask, Err((&message, None))),
                }
            }
        }
    });
    asked
}

fn tab(id: &str, path: &str) -> Value {
    json!({ "tabId": id, "title": id, "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false, "sessionPath": path })
}

/// An ask main leaves unanswered (`play_main`).
const NO_ANSWER: &str = "<no answer>";

fn rig(
    id: u64,
    tabs: Vec<Value>,
    extra: Value,
    reply: impl Fn(&str, &Value) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_with(id, state_of(tabs, extra), move |method, args, _| {
        reply(method, args)
    })
}

/// Main's snapshot: `tabs`, each in window "w", plus `extra`'s fields.
fn state_of(tabs: Vec<Value>, extra: Value) -> Value {
    let windows: Map<String, Value> = tabs
        .iter()
        .map(|tab| (tab["tabId"].as_str().unwrap().to_owned(), json!("w")))
        .collect();
    let mut state = json!({ "enabled": true, "tabs": tabs, "windowOf": windows });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        state[key] = value;
    }
    state
}

fn rig_with(
    id: u64,
    state: Value,
    reply: impl Fn(&str, &Value, &Port<HostState>) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_files(id, state, Caps::default(), &Files::default(), reply)
}

/// `rig_with` with the host's optional methods and the journal files the service keeps.
fn rig_files(
    id: u64,
    state: Value,
    caps: Caps,
    files: &Files,
    reply: impl Fn(&str, &Value, &Port<HostState>) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    rig_tuned(id, state, caps, files, 30, system_clock(), reply)
}

/// `rig_files` whose closes wait `close_wait_ms` for the tab to leave its window.
/// Pause Tokio time in tests that need main to act within these short waits.
fn rig_tuned(
    id: u64,
    state: Value,
    caps: Caps,
    files: &Files,
    close_wait_ms: u64,
    clock: crate::agentctl::journal::Clock,
    reply: impl Fn(&str, &Value, &Port<HostState>) -> Result<Value, String> + Send + 'static,
) -> (AgentControl, Asked) {
    let (writer, reader) = tokio::io::duplex(1 << 20);
    let (tx, _task) = crate::wire::spawn_writer(writer);
    let events = crate::server::test_events(&tx);
    std::mem::forget(tx);
    let port =
        Port::<HostState>::open(&events, id, serde_json::from_value(state).unwrap()).unwrap();
    let asked = play_main(
        port.clone(),
        BufReader::new(reader).lines(),
        Box::new(reply),
    );
    let tuning = Tuning {
        close_wait_ms,
        abort_before_close_ms: 30,
        omp_exit_wait_ms: 30,
        stop_wait_ms: 100,
        ..Tuning::default()
    };
    (
        AgentControl::new(port, caps, files, tuning, clock).unwrap(),
        asked,
    )
}

fn main_of(method: &str, args: &Value) -> Result<Value, String> {
    match method {
        "args.parse" => Ok(json!({ "ok": true, "args": args["args"] })),
        "stored" => Ok(json!([])),
        "command" => Ok(json!({ "success": true, "data": {} })),
        "mail" | "exited" => Ok(Value::Null),
        "release" => Ok(json!(true)),
        other => Err(format!("fake main has no {other}")),
    }
}

fn names(asked: &Asked, method: &str) -> Vec<Value> {
    asked
        .lock()
        .unwrap()
        .iter()
        .filter(|(asked, _)| asked == method)
        .map(|(_, args)| args.clone())
        .collect()
}

#[tokio::test]
async fn a_native_worker_and_its_opener_can_sleep_only_after_their_dispatches_finish() {
    use crate::agentctl::rules::mail::{Mail, MailKind};
    let (control, _) = rig(
        78921,
        vec![tab("a", "/a"), tab("b", "/b"), tab("c", "/c")],
        json!({"parents":{"b":{"callerTabId":"a"},"c":{"callerTabId":"b"}}}),
        main_of,
    );
    for child in ["b", "c"] {
        control.mailbox.dispatch(child);
    }
    assert!(!control.dispatches_settled("a", false));
    assert!(!control.dispatches_settled("b", true));
    control
        .mailbox
        .post(Mail::new("one", "b", "B", "a", MailKind::Done, "done", 0.0))
        .await
        .unwrap();
    assert!(control.dispatches_settled("a", false));
    assert!(!control.dispatches_settled("b", true));
    control
        .mailbox
        .post(Mail::new("two", "c", "C", "b", MailKind::Done, "done", 0.0))
        .await
        .unwrap();
    assert!(control.dispatches_settled("b", true));
    control.mailbox.dispatch("b");
    assert!(!control.dispatches_settled("b", true));
    control.host.port().close();
}

#[tokio::test]
async fn a_list_names_each_session_of_the_window_and_the_stored_ones_are_a_scope_away() {
    let (control, _) = rig(
        7_301,
        vec![
            tab("a", "/s/x_aaaa1111.jsonl"),
            tab("b", "/s/y_bbbb2222.jsonl"),
        ],
        json!({}),
        main_of,
    );
    let outcome = control.run("a", "momo_sessions", json!({}), None).await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.starts_with("2 sessions in this window:\n- a \"a\" (saved id aaaa1111) [this session]\n  idle; folder /w"));
    assert!(
        outcome
            .text
            .contains("- b \"b\" (saved id bbbb2222)\n  idle; folder /w")
    );
    assert!(
        outcome
            .text
            .contains("Saved sessions, closed ones too: scope stored.\nNo paired devices.")
    );
    let mine = control
        .run("a", "momo_sessions", json!({ "status": "running" }), None)
        .await;
    assert!(
        mine.text.starts_with("0 sessions in this window:\n"),
        "{}",
        mine.text
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_resuming_worker_is_neither_an_idle_tab_nor_a_finished_result() {
    let mut worker = tab("b", "/s/y_bbbb2222.jsonl");
    worker["resuming"] = json!(true);
    let (control, _) = rig(
        78_922,
        vec![tab("a", "/s/x_aaaa1111.jsonl"), worker],
        json!({}),
        main_of,
    );
    for (status, listed) in [("idle", false), ("running", true)] {
        let list = control
            .run("a", "momo_sessions", json!({ "status": status }), None)
            .await;
        assert!(!list.is_error, "{}", list.text);
        assert_eq!(list.text.contains("- b \"b\""), listed, "{}", list.text);
    }
    let result = control
        .run(
            "a",
            "momo_session_result",
            json!({ "session": "b", "wait": true, "timeout_seconds": 0 }),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(result.text.contains("0/1 finished"), "{}", result.text);
    control.host.port().close();
}

#[tokio::test]
async fn reopen_reports_partial_catalogs_only_for_missing_ids_and_on_the_right_device() {
    let (control, asked) = rig(
        75842,
        vec![tab("a", "/s/x_1.jsonl")],
        json!({"devices":[{"id":"d1","name":"Desk","state":"online"}]}),
        |method, args| {
            if method != "stored" || args["device"] != "d1" {
                return main_of(method, args);
            }
            let rows = json!([{"id":"visible123","path":"/s/visible.jsonl","cwd":"/w"}]);
            Ok(if args["includeSources"] == true {
                json!({"sessions":rows,"sources":{"stock":true,"native":false,"live":true}})
            } else {
                rows
            })
        },
    );
    for (device, incomplete) in [(None, true), (Some("Desk"), true), (Some("local"), false)] {
        let mut args = json!({"reopen":"0123456789abcdef"});
        if let Some(device) = device {
            args["device"] = json!(device);
        }
        let result = control.run("a", "momo_session_open", args, None).await;
        assert!(
            result.is_error && !result.text.contains("tab id"),
            "{}",
            result.text
        );
        assert_eq!(
            result.text.contains("incomplete"),
            incomplete,
            "{}",
            result.text
        );
        assert_eq!(result.text.contains("Desk"), incomplete, "{}", result.text);
    }
    let (row, _) = control.stored_session("visible123", None).await.unwrap();
    assert_eq!(row.unwrap().device.as_deref(), Some("d1"));
    assert!(names(&asked, "spawn").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn reopen_keeps_a_late_holders_ownership() {
    let (control, _) = rig_with(
        75844,
        state_of(vec![tab("caller", "/s/boss.jsonl")], json!({})),
        |method, args, port| match method {
            "stored" => {
                Ok(json!([{"id":"saved123","path":"momo-journal:codex:saved123","cwd":"/w"}]))
            }
            "spawn" => {
                let state = state_of(
                    vec![
                        tab("caller", "/s/boss.jsonl"),
                        tab("holder", "native-thread"),
                    ],
                    json!({}),
                );
                crate::ports::apply_state(port, 1, &state.to_string()).unwrap();
                Ok(json!({"tabId":"holder","attached":true}))
            }
            _ => main_of(method, args),
        },
    );
    let result = control
        .run(
            "caller",
            "momo_session_open",
            json!({"reopen":"saved123"}),
            None,
        )
        .await;
    assert!(
        !result.is_error && result.text.contains("joined"),
        "{}",
        result.text
    );
    let state = control.host.state();
    let tabs = state.tabs("caller").unwrap();
    assert!(control.opened_by(&state, "caller", &tabs).is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn reopen_reports_closed_tab_ids_and_continues_an_owned_child_by_journal() {
    let backend = crate::agent::BackendId::ProviderCli(crate::agent::ProviderCliKind::Codex);
    let id = crate::agent::journal::cli_journal_id(backend, "owned-thread");
    let journal = crate::sessions::journal_ref(backend, &id);
    let listed = journal.clone();
    let (control, asked) = rig(
        75843,
        vec![
            tab("caller", "/s/boss.jsonl"),
            tab("returned", "/s/live.jsonl"),
        ],
        json!({}),
        move |method, args| match method {
            "stored" => Ok(json!([{"id":listed,"path":listed,"cwd":"/w"}])),
            "spawn" => Ok(json!({"tabId":"returned"})),
            _ => main_of(method, args),
        },
    );
    let tabs = control.host.state().tabs("caller").unwrap();
    let caller = &tabs[0];
    let mut old = tabs[1].clone();
    old.tab_id = "closed123".into();
    old.backend = Some(backend);
    old.session_path = Some("owned-thread".into());
    control.remember_closed(&old, Some(caller), "test");
    let reply = control
        .run(
            "caller",
            "momo_session_open",
            json!({"reopen":"closed123"}),
            None,
        )
        .await;
    assert!(
        reply.is_error && reply.text.contains("was a tab id"),
        "{}",
        reply.text
    );
    // A different caller can read the old id, but the suggested reopen must
    // use the saved id the owner actually lists, never that former tab id.
    let reply = control
        .run(
            "returned",
            "momo_session_send",
            json!({"session":"closed123","message":"Hello"}),
            None,
        )
        .await;
    assert!(
        reply.is_error && reply.text.contains(&journal),
        "{}",
        reply.text
    );
    assert!(control.mem().stored.get("closed123").is_none());
    assert!(names(&asked, "spawn").is_empty());
    let reopened = control
        .send_target(caller, &tabs, "closed123")
        .await
        .unwrap();
    assert_eq!(reopened.tab_id, "returned");
    let requests = names(&asked, "spawn");
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["request"]["sessionPath"], journal);
    control.host.port().close();
}

#[tokio::test]
async fn stored_actions_match_the_owner_and_availability_of_each_session() {
    let (control, asked) = rig(
        75841,
        vec![tab("a", "/s/x_1.jsonl")],
        json!({"devices":[{"id":"d1","name":"Desk","state":"online"}]}),
        |method, args| {
            if method != "stored" || args["device"] != "d1" {
                return main_of(method, args);
            }
            let mut rows = vec![
                json!({"id":"regular","path":"momo-journal:codex:work","cwd":"/regular","title":"Ada home chat"}),
                json!({"id":"archive","path":"momo-journal:codex:old","cwd":"/archive","historyOnly":true}),
                json!({"id":"active","path":"momo-journal:codex:live","cwd":"/active","heldOnHost":true}),
                json!({"id":"hidden","path":"momo-journal:codex:secret","cwd":"/hidden","hidden":true}),
            ];
            if args["forAgents"] == true {
                rows.push(
                    json!({"id":"momo-journal:codex:home","path":"momo-journal:codex:home",
                    "title":"Ada home chat","cwd":"/home","botChatId":"ada"}),
                );
            }
            Ok(json!(rows))
        },
    );
    for (folder, action) in [
        ("home", "bot:Ada@Desk"),
        ("regular", "reopen"),
        ("archive", "momo_session_read"),
        ("active", "momo_session_send"),
        ("hidden", "hidden from agents"),
    ] {
        let result = control
            .run(
                "a",
                "momo_sessions",
                json!({
                    "scope":"stored","device":"Desk","folder":folder
                }),
                None,
            )
            .await;
        assert!(
            !result.is_error && result.text.contains(action),
            "{}",
            result.text
        );
        assert_eq!(
            result.text.contains("reopen"),
            folder == "regular",
            "{}",
            result.text
        );
        assert_eq!(
            result.text.contains("bot:Ada@Desk"),
            folder == "home",
            "{}",
            result.text
        );
    }
    assert!(
        control
            .mem()
            .stored
            .get("momo-journal:codex:home")
            .is_none()
    );
    for (session, hint) in [
        ("momo-journal:codex:home", "bot:<name>@<device>"),
        ("archive", "momo_session_read"),
    ] {
        let reply = control
            .run(
                "a",
                "momo_session_send",
                json!({"session":session,"message":"Hello"}),
                None,
            )
            .await;
        assert!(
            reply.is_error && reply.text.contains(hint),
            "{}",
            reply.text
        );
        assert!(!reply.text.contains("reopen"), "{}", reply.text);
    }
    assert!(names(&asked, "spawn").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn stored_on_windows_matches_antigravity_home_and_regular_journals_across_path_spellings() {
    let (control, _) = rig(
        7584,
        vec![tab("a", "/s/x_1.jsonl")],
        json!({"devices":[{"id":"d1","name":"Desk","state":"online"}]}),
        |method, args| {
            if method != "stored" {
                return main_of(method, args);
            }
            assert_eq!(args["forAgents"], true);
            assert_eq!(args["device"], "d1");
            Ok(json!([
                {"id":"momo-journal:antigravity:games","path":"momo-journal:antigravity:games",
                 "title":"게임즈 home chat","cwd":r"\\?\C:\Users\test\bots\게임즈","botChatId":"games"},
                {"id":"momo-journal:antigravity:regular","path":"momo-journal:antigravity:regular",
                 "title":"Regular","cwd":r"c:\users\test\projects"}
            ]))
        },
    );
    for (folder, names) in [
        ("C:/Users/test/", vec!["games", "regular"]),
        (r"c:\Users\TEST\bots", vec!["games"]),
        ("projects", vec!["regular"]),
    ] {
        let outcome = control
            .run(
                "a",
                "momo_sessions",
                json!({"device":"Desk","scope":"stored","folder":folder}),
                None,
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        for name in ["games", "regular"] {
            assert_eq!(
                outcome
                    .text
                    .contains(&format!("momo-journal:antigravity:{name}")),
                names.contains(&name),
                "{}",
                outcome.text
            );
        }
    }
    {
        let stored = &control.mem().stored;
        assert!(stored.get("momo-journal:antigravity:games").is_none());
        assert!(stored.get("momo-journal:antigravity:regular").is_some());
    }
    control.host.port().close();
}

#[tokio::test]
async fn a_stored_list_refuses_a_status_filter() {
    let (control, _) = rig(7_302, vec![tab("a", "/s/x_1.jsonl")], json!({}), main_of);
    let outcome = control
        .run(
            "a",
            "momo_sessions",
            json!({ "scope": "stored", "status": "idle" }),
            None,
        )
        .await;
    assert_eq!(
        outcome.text,
        "status filters open sessions; leave it out with scope stored."
    );
    control.host.port().close();
}

/// Main's index: the caller, the child it opened whose tab closed, and a session nobody opened.
fn main_with_saved(method: &str, args: &Value) -> Result<Value, String> {
    let row = |id: &str, path: &str| json!({ "id": id, "path": path, "title": id, "cwd": "/w", "modified": "2026-11-20T00:00:00Z", "messageCount": 2, "status": "complete" });
    match method {
        "stored" => Ok(json!([
            row("boss1111", "/s/x_boss1111.jsonl"),
            row("kid22222", "/s/y_kid22222.jsonl"),
            row("else3333", "/s/z_else3333.jsonl"),
        ])),
        other => main_of(other, args),
    }
}

#[tokio::test]
async fn mine_lists_the_sessions_the_caller_opened_whose_tabs_closed_and_open_ones_in_any_window() {
    let far = tab("far", "/s/w_far44444.jsonl");
    let (control, _) = rig(
        7_390,
        vec![tab("boss", "/s/x_boss1111.jsonl"), far],
        json!({
            "windowOf": { "boss": "w", "far": "w2" },
            "parents": { "far": { "callerTabId": "boss" } },
            "closedChildren": [{ "path": "/s/y_kid22222.jsonl", "openedBySession": "/s/x_boss1111.jsonl", "openedByDevice": "", "title": "kid22222", "cwd": "/w", "closedAt": 5.0 }],
        }),
        main_with_saved,
    );
    let stored = control
        .run(
            "boss",
            "momo_sessions",
            json!({ "scope": "stored", "mine": true }),
            None,
        )
        .await;
    assert!(!stored.is_error, "{}", stored.text);
    assert!(stored.text.contains("kid22222"), "{}", stored.text);
    assert!(!stored.text.contains("else3333"), "{}", stored.text);
    assert!(!stored.text.contains("boss1111"), "{}", stored.text);
    let open = control
        .run("boss", "momo_sessions", json!({ "mine": true }), None)
        .await;
    assert!(!open.is_error, "{}", open.text);
    assert!(open.text.contains("- far \"far\""), "{}", open.text);
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_view_joined_only_to_reach_a_session_closes_when_the_call_ends() {
    // The view main makes is already in the window (no session file yet), ready.
    let mut view = tab("view1", "");
    view.as_object_mut().unwrap().remove("sessionPath");
    let attached = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let existing = attached.clone();
    let (control, asked) = rig(
        7_391,
        vec![tab("boss", "/s/x_boss1111.jsonl"), view],
        // Open here in a tab this computer runs for a paired device: the row says so from this computer's summaries.
        json!({ "summaries": { "": [{ "sessionPath": "/s/far_far55555.jsonl", "status": "ready", "openFor": "d9" }] } }),
        move |method, args| match method {
            "stored" => Ok(
                json!([{ "id": "far55555", "path": "/s/far_far55555.jsonl", "title": "Far", "cwd": "/w" }]),
            ),
            "spawn" if existing.load(std::sync::atomic::Ordering::SeqCst) => {
                Ok(json!({"tabId":"view1","attached":true,"joined":true}))
            }
            "spawn" => Ok(json!({ "tabId": "view1" })),
            other => main_of(other, args),
        },
    );
    let closes = |asked: &Asked| {
        names(asked, "view")
            .into_iter()
            .filter(|view| view["event"]["how"] == "close")
            .map(|view| view["event"]["tabId"].clone())
            .collect::<Vec<_>>()
    };
    let answered = control
        .run(
            "boss",
            "momo_session_answer",
            json!({ "session": "far55555", "choice": "yes" }),
            None,
        )
        .await;
    assert_eq!(names(&asked, "spawn").len(), 1, "{}", answered.text);
    assert_eq!(closes(&asked), vec![json!("view1")], "{}", answered.text);
    // A show joins to be seen: that view stays.
    control
        .run(
            "boss",
            "momo_tab_focus",
            json!({ "session": "far55555" }),
            None,
        )
        .await;
    assert_eq!(names(&asked, "spawn").len(), 2);
    assert_eq!(closes(&asked).len(), 1);
    // A late local holder can add this window as a viewer without creating
    // another tab. Finishing the call must leave that holder alone.
    attached.store(true, std::sync::atomic::Ordering::SeqCst);
    control
        .run(
            "boss",
            "momo_session_answer",
            json!({"session":"far55555","choice":"yes"}),
            None,
        )
        .await;
    assert_eq!(names(&asked, "spawn").len(), 3);
    assert_eq!(closes(&asked).len(), 1);
    control.host.port().close();
}

#[tokio::test]
async fn an_open_marks_the_child_a_worker_and_sends_its_message_wrapped() {
    let (control, asked) = rig(
        7_303,
        vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_1.jsonl")],
        json!({}),
        |method, args| match method {
            "spawn" => Ok(json!({ "tabId": "c1" })),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_open",
            json!({ "message": "Title: do it\nbody", "folder": "/w" }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(outcome.text.starts_with("Opened session c1 in /w. It is working on your message.\nThey report back to you with momo_report"), "{}", outcome.text);
    let commands: Vec<Value> = names(&asked, "command")
        .into_iter()
        .map(|args| args["command"].clone())
        .collect();
    assert_eq!(commands[0]["type"], "agent_control_worker");
    assert_eq!(commands[0]["from"], "a");
    assert_eq!(commands[1]["type"], "prompt");
    assert_eq!(commands[1]["streamingBehavior"], "followUp");
    assert!(
        commands[1]["message"]
            .as_str()
            .unwrap()
            .contains("[momo dispatch d1:")
    );
    // The open's own reservation is gone and the child is the caller's.
    assert_eq!(control.children_of("a"), vec!["c1".to_owned()]);
    let spawn = &names(&asked, "spawn")[0];
    assert_eq!(spawn["request"]["folder"], "/w");
    assert_eq!(spawn["request"]["task"], "do it");
    control.host.port().close();
}

#[tokio::test]
async fn routing_keeps_the_stock_task_model_and_its_explicit_effort_together() {
    let (control, asked) = rig(
        79_888,
        vec![tab("a", "/s/a.jsonl"), tab("c1", "/s/c1.jsonl")],
        json!({}),
        |method, args| match method {
            "spawn" => Ok(json!({"tabId":"c1"})),
            "command" if args["command"]["type"] == "get_available_models" => Ok(json!({
                "success":true,"data":{"models":[{"provider":"acme","id":"chosen","accountId":"pinned"}]}
            })),
            "command" if args["command"]["type"] == "get_model_roles" => Ok(json!({
                "success":true,"data":{"roles":[{"id":"task","effective":{
                    "model":"acme/chosen","thinkingLevel":"xhigh","source":"configured"
                }}]}
            })),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_open",
            json!({
                "model":"task","throwaway":true,"message":"git status"
            }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        names(&asked, "spawn")[0]["request"]
            .get("workerRoute")
            .is_none()
    );
    let commands = child_commands(&asked, "c1");
    control.host.port().close();
    let index = commands
        .iter()
        .position(|cmd| cmd["type"] == "set_model")
        .unwrap();
    assert_eq!(
        commands[index],
        json!({
            "type":"set_model","provider":"acme","modelId":"chosen","accountId":"pinned"
        })
    );
    assert_eq!(
        commands[index + 1],
        json!({"type":"set_thinking_level","level":"xhigh"})
    );
    assert_eq!(commands[index + 2]["type"], "prompt");
}

#[tokio::test]
async fn routing_prefers_a_light_model_for_throwaway_checks_but_keeps_the_worker_pool() {
    let (control, asked) = rig(
        79_889,
        vec![tab("a", "/s/a.jsonl"), tab("c1", "/s/c1.jsonl")],
        json!({}),
        |method, args| match method {
            "spawn" => Ok(json!({"tabId":"c1"})),
            other => main_of(other, args),
        },
    );
    for (slot, brief, expected) in [
        (0, "결과 확인해줘", "light"),
        (1, "debug the deadlock in the Rust core", "complex"),
    ] {
        let outcome = control
            .run(
                "a",
                "momo_session_open",
                json!({"message":brief,"throwaway":true}),
                None,
            )
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
        assert_eq!(
            names(&asked, "spawn")[slot]["request"]["workerRoute"],
            json!({"role":"worker","slot":slot,"nature":expected})
        );
    }
    control.host.port().close();
}

#[tokio::test]
async fn native_worker_model_roles_are_not_requested_for_a_bare_model_id() {
    let mut child = tab("c1", "/s/c1.jsonl");
    child["backend"] = json!({"kind":"provider_cli", "provider":"codex"});
    let (control, asked) = rig(
        79_319,
        vec![tab("a", "/s/a.jsonl"), child],
        json!({}),
        |method, args| match method {
            "spawn" => Ok(json!({"tabId":"c1"})),
            "command" if args["command"]["type"] == "get_available_models" => {
                Ok(json!({"success":true,"data":{"models":[{"provider":"acme","id":"alpha"}]}}))
            }
            "command" if args["command"]["type"] == "get_model_roles" => {
                Ok(json!({"success":false,"error":"unsupported_backend_command"}))
            }
            other => main_of(other, args),
        },
    );
    let result = control
        .run("a", "momo_session_open", json!({"model":"alpha"}), None)
        .await;
    let commands = child_commands(&asked, "c1");
    assert!(!commands.iter().any(|cmd| cmd["type"] == "get_model_roles"));
    assert!(!result.is_error, "{}", result.text);
    assert!(
        commands
            .iter()
            .any(|cmd| cmd["type"] == "set_model" && cmd["modelId"] == "alpha")
    );
    control.host.port().close();
}

#[tokio::test]
async fn orchestration_roles_are_allocated_once_per_child_before_spawn() {
    let (control, asked) = rig(
        79_312,
        vec![tab("a", "/s/a.jsonl"), tab("c1", "/s/c1.jsonl")],
        json!({}),
        |method, args| {
            if method == "spawn" {
                Ok(json!({"tabId":"c1"}))
            } else {
                main_of(method, args)
            }
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_open",
            json!({"sessions":[
                {"model":"design"}, {"model":"review"}, {"model":"design"}, {},
                {"model":"image"}, {"model":"Image"}
            ]}),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let mut routes: Vec<_> = names(&asked, "spawn")
        .into_iter()
        .map(|args| args["request"]["workerRoute"].to_string())
        .collect();
    routes.sort();
    let mut expected = [
        json!({"role":"design","slot":0}),
        json!({"role":"design","slot":1}),
        json!({"role":"review","slot":0}),
        json!({"role":"worker","slot":0}),
        json!({"role":"image","slot":0}),
        json!({"role":"image","slot":1}),
    ]
    .map(|r| r.to_string());
    expected.sort();
    assert_eq!(routes, expected);
    assert!(
        !names(&asked, "command")
            .iter()
            .any(|args| args["command"]["type"] == "get_model_roles")
    );
    control.host.port().close();
}

#[tokio::test]
async fn an_open_without_a_model_spreads_over_the_worker_pool_round_robin() {
    // Settings › Orchestration's worker pool is [A, B, C]: three opens that name no model take slots 0, 1 and 2 of the
    // worker role (main picks pool[slot % len], `workerSelection`), never the caller's model three times. An explicit
    // `worker` shares the same rotation; a `design` open has its own.
    let mut tabs = vec![tab("a", "/s/a.jsonl")];
    tabs.extend((1..=6).map(|n| tab(&format!("c{n}"), &format!("/s/c{n}.jsonl"))));
    let (control, asked) = rig(79_314, tabs, json!({}), {
        let spawned = Mutex::new(0);
        move |method, args| match method {
            "spawn" => {
                let mut n = spawned.lock().unwrap();
                *n += 1;
                Ok(json!({ "tabId": format!("c{n}") }))
            }
            other => main_of(other, args),
        }
    });
    for one in [
        json!({ "message": "one" }),
        json!({ "message": "two", "model": "" }),
        json!({ "message": "three", "throwaway": true }),
        json!({ "message": "four", "model": "Worker" }),
        json!({ "message": "five", "model": "design" }),
        json!({ "message": "six", "model": "design" }),
    ] {
        let outcome = control.run("a", "momo_session_open", one, None).await;
        assert!(!outcome.is_error, "{}", outcome.text);
    }
    let routes: Vec<Value> = names(&asked, "spawn")
        .into_iter()
        .map(|args| args["request"]["workerRoute"].clone())
        .collect();
    assert_eq!(
        routes,
        vec![
            json!({"role":"worker","slot":0}),
            json!({"role":"worker","slot":1}),
            json!({"role":"worker","slot":2}),
            json!({"role":"worker","slot":3}),
            json!({"role":"design","slot":0}),
            json!({"role":"design","slot":1}),
        ]
    );
    // The pool's model reaches the child through its spawn, not a `set_model` to the caller's or any named model.
    assert!(
        !names(&asked, "command")
            .iter()
            .any(|args| args["command"]["type"] == "set_model")
    );
    control.host.port().close();
}

#[tokio::test]
async fn an_open_naming_a_provider_model_switches_the_child_onto_that_providers_account() {
    // The child opened on the default Claude Code backend; its catalog lists every registered account's models, each
    // naming the account that serves it. `google/…` must go to the Antigravity account and `openai-codex/…` to the
    // Codex one, never be set on Claude Code as `claude_code/gemini-4-neon`.
    let (control, asked) = rig(
        79_313,
        vec![
            tab("a", "/s/a.jsonl"),
            tab("c1", "/s/c1.jsonl"),
            tab("c2", "/s/c2.jsonl"),
        ],
        json!({}),
        {
            let spawned = Mutex::new(0);
            move |method, args| match method {
                "spawn" => {
                    let mut n = spawned.lock().unwrap();
                    *n += 1;
                    Ok(json!({ "tabId": format!("c{n}") }))
                }
                "command" if args["command"]["type"] == "get_available_models" => Ok(json!({
                    "success": true,
                    "data": { "models": [
                        { "provider": "anthropic", "id": "claude-opus-5-5", "accountId": "acc_claude" },
                        { "provider": "google", "id": "gemini-4-neon", "accountId": "acc_agy" },
                        { "provider": "openai-codex", "id": "gpt-6.2-astra", "accountId": "acc_codex" },
                    ] }
                })),
                other => main_of(other, args),
            }
        },
    );
    for model in ["google/gemini-4-neon", "openai-codex/gpt-6.2-astra"] {
        let outcome = control
            .run("a", "momo_session_open", json!({ "model": model }), None)
            .await;
        assert!(!outcome.is_error, "{}", outcome.text);
    }
    let set_model = |tab: &str| {
        child_commands(&asked, tab)
            .into_iter()
            .find(|command| command["type"] == "set_model")
            .unwrap()
    };
    assert_eq!(
        set_model("c1"),
        json!({ "type": "set_model", "provider": "google", "modelId": "gemini-4-neon", "accountId": "acc_agy" })
    );
    assert_eq!(
        set_model("c2"),
        json!({ "type": "set_model", "provider": "openai-codex", "modelId": "gpt-6.2-astra", "accountId": "acc_codex" })
    );
    // A named model is no orchestration role: the spawn carries no worker route of its own.
    assert!(
        names(&asked, "spawn")
            .iter()
            .all(|args| args["request"].get("workerRoute").is_none())
    );
    control.host.port().close();
}

#[tokio::test]
async fn explicit_provider_model_bypasses_the_codex_worker_at_spawn() {
    let wanted = "anthropic/claude-fable-5-2";
    let (control, asked) = rig(
        79_315,
        vec![tab("home", "/s/home"), tab("child", "/s/child")],
        json!({}),
        move |method, args| match method {
            "spawn" if args["request"]["requestedModel"] == wanted => {
                Ok(json!({"tabId":"child","selectedModel":wanted}))
            }
            // Without the selector the desktop starts its configured Codex worker.
            "spawn" => Ok(json!({"tabId":"child"})),
            "command" if args["command"]["type"] == "get_available_models" => Ok(json!({
                "success":true,"data":{"models":[
                    {"provider":"anthropic","id":"claude-fable-5-2","accountId":"claude"}
                ]}
            })),
            "command" if args["command"]["type"] == "set_model" => Ok(json!({
                "success":false,"error":"account `claude` belongs to backend `claude_code` (expected `codex`)"
            })),
            other => main_of(other, args),
        },
    );
    let result = control
        .run("home", "momo_session_open", json!({"model":wanted}), None)
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(result.text.contains(wanted), "{}", result.text);
    let spawn = &names(&asked, "spawn")[0]["request"];
    assert_eq!(spawn["requestedModel"], wanted);
    assert!(spawn.get("workerRoute").is_none());
    assert!(
        child_commands(&asked, "child")
            .iter()
            .all(|cmd| cmd["type"] != "set_model")
    );
    control.host.port().close();
}

/// The commands main was asked to run on `tab_id`, in order.
fn child_commands(asked: &Asked, tab_id: &str) -> Vec<Value> {
    names(asked, "command")
        .into_iter()
        .filter(|args| args["tabId"] == tab_id)
        .map(|args| args["command"].clone())
        .collect()
}

#[tokio::test]
async fn a_removed_mode_refuses_the_whole_batch_before_opening_a_tab() {
    let (control, asked) = rig(7_323, vec![tab("a", "/s/x_1.jsonl")], json!({}), main_of);
    let outcome = control
        .run(
            "a",
            "momo_session_open",
            json!({ "sessions": [{"message": "first"}, {"message": "next", "mode": "plan"}] }),
            None,
        )
        .await;
    assert_eq!(
        outcome.text,
        r#"Plan mode was removed from Momo: open the session with mode "goal" (the message becomes its goal) or with no mode (a plain first message)."#
    );
    assert!(names(&asked, "spawn").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn a_backlog_one_short_of_the_old_global_limit_does_not_block_worker_opens() {
    use crate::agentctl::journal::send_outbox::{SEND_OUTBOX_MAX, SendOutbox};

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("send-outbox.json");
    // A relaunch with messages for tabs that aren't open. No sweep can confirm them yet.
    let now = system_clock()();
    let backlog: Vec<_> = (1..SEND_OUTBOX_MAX).map(|n| json!({
        "mark":"[momo dispatch d1:", "dispatch":1, "sessionPath":format!("/s/old{n}.jsonl"),
        "from":"/s/a.jsonl", "body":"old", "message":"old", "streamingBehavior":"steer", "at":now
    })).collect();
    std::fs::write(&file, serde_json::to_vec(&backlog).unwrap()).unwrap();
    let files = Files {
        send_outbox: Some(JournalFile {
            file: Some(file.clone()),
        }),
        ..Files::default()
    };
    let state = |pending| {
        let mut tabs = vec![tab("a", "/s/a.jsonl")];
        tabs.extend((1..=7).map(|n| {
            let mut worker = tab(&format!("c{n}"), &format!("/s/c{n}.jsonl"));
            worker["setupPending"] = json!(pending);
            worker
        }));
        state_of(tabs, json!({}))
    };
    let spawned = Mutex::new(0);
    let delivered = Mutex::new(std::collections::HashSet::new());
    let (control, asked) = rig_files(
        78_536,
        state(true),
        Caps {
            sent_marks: true,
            ..Caps::default()
        },
        &files,
        move |method, args, _| match method {
            "spawn" => {
                let mut n = spawned.lock().unwrap();
                *n += 1;
                Ok(json!({"tabId":format!("c{n}")}))
            }
            "sentMarks" if delivered.lock().unwrap().contains(&args["tabId"]) => {
                Ok(json!({"instance":"instance","journaled":args["marks"]}))
            }
            "sentMarks" => Ok(json!({"instance":"instance","journaled":[]})),
            "command" if args["command"]["type"] == "agent_control_aside" => {
                Ok(json!({"success":true,"data":{"idle":true}}))
            }
            "command" if args["command"]["type"] == "prompt" => {
                delivered.lock().unwrap().insert(args["tabId"].clone());
                main_of(method, args)
            }
            other => main_of(other, args),
        },
    );
    let brief = |n| json!({"message":format!("brief {n}"), "worktree":true, "folder":"/main"});
    let batch: Vec<_> = (1..=6).map(brief).collect();
    for args in [json!({"sessions":batch}), brief(7)] {
        let result = control.run("a", "momo_session_open", args, None).await;
        assert!(
            !result.is_error && !result.text.contains("outbox is full"),
            "{}",
            result.text
        );
    }
    control.redeliver_sends().await.unwrap();
    assert!(names(&asked, "sentMarks").is_empty());
    let saved = SendOutbox::new(Some(file.clone()));
    assert_eq!(saved.pending().len(), backlog.len() + 7);
    for n in 1..=7 {
        let entries = saved.owed_to(&format!("/s/c{n}.jsonl"), None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].dispatch, Some(1));
        assert!(entries[0].instance.is_none());
    }

    // A receipt for d1 on each worker must leave all unrelated d1 messages intact.
    crate::ports::apply_state(control.host.port(), 1, &state(false).to_string()).unwrap();
    control.redeliver_sends().await.unwrap();
    control.redeliver_sends().await.unwrap();
    for n in 1..=7 {
        let prompts = child_commands(&asked, &format!("c{n}"))
            .into_iter()
            .filter(|command| command["type"] == "prompt")
            .count();
        assert_eq!(prompts, 1);
    }
    let left = SendOutbox::new(Some(file)).pending();
    assert_eq!(left.len(), backlog.len());
    assert!(left.iter().all(|entry| entry.body == "old"));
    control.host.port().close();
}

#[tokio::test]
async fn worker_setup_returns_the_id_before_the_first_turn_and_preserves_dispatch_order() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("send-outbox.json");
    let files = Files {
        send_outbox: Some(JournalFile {
            file: Some(file.clone()),
        }),
        ..Files::default()
    };
    let path = "/s/worker_1.jsonl";
    let state = |pending| {
        let mut worker = tab("worker", path);
        worker["setupPending"] = json!(pending);
        state_of(
            vec![tab("a", "/s/opener_1.jsonl"), worker],
            json!({"parents":{"worker":{"callerTabId":"a"}}}),
        )
    };
    let (control, asked) = rig_files(
        78_528,
        state(true),
        Caps {
            sent_marks: true,
            ..Caps::default()
        },
        &files,
        |method, args, _| match method {
            "spawn" => Ok(
                json!({"tabId":"worker","worktree":{"path":"/w","branch":"work","baseCwd":"/main"}}),
            ),
            "sentMarks" => Ok(json!({"instance":"instance","journaled":[]})),
            "command" if args["command"]["type"] == "agent_control_aside" => {
                Ok(json!({"success":true,"data":{"idle":true}}))
            }
            other => main_of(other, args),
        },
    );
    let opened = control
        .run(
            "a",
            "momo_session_open",
            json!({
                "message": "first brief", "worktree":true, "folder":"/main"
            }),
            None,
        )
        .await;
    assert!(
        opened.text.starts_with("Opened session worker"),
        "{}",
        opened.text
    );
    assert!(opened.text.contains("queued"), "{}", opened.text);
    let status = control
        .run(
            "a",
            "momo_session_result",
            json!({"session":"worker"}),
            None,
        )
        .await;
    assert!(
        status.text.contains("starting (worktree setup)"),
        "{}",
        status.text
    );
    let sent = control
        .run(
            "a",
            "momo_session_send",
            json!({
                "session":"worker", "message":"second brief"
            }),
            None,
        )
        .await;
    assert!(!sent.is_error && sent.text.contains("d2"), "{}", sent.text);
    control.redeliver_sends().await.unwrap();
    assert!(
        child_commands(&asked, "worker")
            .iter()
            .all(|command| command["type"] != "prompt" && command["type"] != "agent_control_aside")
    );
    let saved = crate::agentctl::journal::send_outbox::SendOutbox::new(Some(file));
    let entries = saved.owed_to(path, None);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|entry| entry.instance.is_none()));
    assert_eq!(entries[0].before[0]["type"], "agent_control_worker");
    assert!(entries[0].before[0].get("worktree").is_none());

    crate::ports::apply_state(control.host.port(), 1, &state(false).to_string()).unwrap();
    assert!(control.deliver_to(path, None).await);
    control.redeliver_sends().await.unwrap();
    let prompts: Vec<_> = child_commands(&asked, "worker")
        .into_iter()
        .filter(|command| command["type"] == "prompt")
        .map(|command| command["message"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[0].contains("first brief") && prompts[0].contains("dispatch d1:"));
    assert!(prompts[1].contains("second brief") && prompts[1].contains("dispatch d2:"));
    control.host.port().close();
}

#[tokio::test]
async fn an_open_cut_off_by_a_quit_gives_its_child_the_setup_and_first_message_once_after_the_relaunch()
 {
    // 19 Nov 2026: a child opened during the update's restart countdown came back "not started", untitled and
    // without its brief; the opener had to send it again by hand.
    let dir = std::env::temp_dir().join(format!("open-first-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = Files {
        send_outbox: Some(JournalFile {
            file: Some(dir.join("send-outbox.json")),
        }),
        ..Files::default()
    };
    let caps = Caps {
        sent_marks: true,
        ..Caps::default()
    };
    let brief = json!({ "message": "Title: do it\nbody", "folder": "/w" });

    // Quit while the first message is on its way: main never answers it, and the core goes with the app.
    let prompt_seen = Arc::new(Notify::new());
    let seen = prompt_seen.clone();
    let (before, asked_before) = rig_files(
        7_320,
        state_of(
            vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_1.jsonl")],
            json!({}),
        ),
        caps,
        &files,
        move |method, args, _| match method {
            "spawn" => Ok(json!({ "tabId": "c1" })),
            "sentMarks" => Ok(json!({ "instance": "omp-1", "journaled": [] })),
            "command" if args["tabId"] == "c1" && args["command"]["type"] == "prompt" => {
                seen.notify_one();
                Err(NO_ANSWER.to_owned())
            }
            other => main_of(other, args),
        },
    );
    // Drop the open only after main recorded the prompt. Setup and sentMarks can take longer on a busy runner.
    tokio::select! {
        biased;
        outcome = before.run("a", "momo_session_open", brief, None) => {
            panic!("open finished without an answer to the first prompt: {}", outcome.text);
        }
        () = prompt_seen.notified() => {}
        () = tokio::time::sleep(std::time::Duration::from_secs(10)) => {
            panic!("the first prompt never reached main: {:?}", child_commands(&asked_before, "c1"));
        }
    }
    let sent_before: Vec<Value> = child_commands(&asked_before, "c1")
        .into_iter()
        .map(|command| command["type"].clone())
        .collect();
    assert_eq!(
        sent_before,
        vec![json!("agent_control_worker"), json!("prompt")]
    );
    assert!(
        names(&asked_before, "command")
            .iter()
            .filter(|args| args["tabId"] == "c1")
            .all(|args| args["noDeadline"] == true),
        "the worker setup and first prompt must wait for main's answer"
    );
    before.host.port().close();
    drop(before);

    // The relaunch restores the child under another tab id, a new omp that never had the message.
    let journaled = Arc::new(Mutex::new(false));
    let journal = journaled.clone();
    let (after, asked) = rig_files(
        7_321,
        state_of(
            vec![tab("a", "/s/x_1.jsonl"), tab("c9", "/s/c_1.jsonl")],
            json!({}),
        ),
        caps,
        &files,
        move |method, args, _| match method {
            "sentMarks" if *journal.lock().unwrap() => {
                Ok(json!({ "instance": "omp-2", "journaled": args["marks"] }))
            }
            "sentMarks" => Ok(json!({ "instance": "omp-2", "journaled": [] })),
            // A new omp has no turn running: its bridge sends nothing and says so, and main prompts it.
            "command" if args["command"]["type"] == "agent_control_aside" => {
                Ok(json!({ "success": true, "data": { "idle": true } }))
            }
            other => main_of(other, args),
        },
    );
    after.redeliver_sends().await.unwrap();
    let commands = child_commands(&asked, "c9");
    let kinds: Vec<Value> = commands
        .iter()
        .map(|command| command["type"].clone())
        .collect();
    assert_eq!(
        kinds,
        vec![
            json!("agent_control_worker"),
            json!("agent_control_aside"),
            json!("prompt")
        ]
    );
    let message = commands[2]["message"].as_str().unwrap();
    assert!(message.contains("[momo dispatch d1:"), "{message}");
    assert!(message.contains("Title: do it"), "{message}");

    // The same omp holds it now: never again, and once its journal has it the record goes.
    after.redeliver_sends().await.unwrap();
    assert_eq!(
        child_commands(&asked, "c9")
            .iter()
            .filter(|c| c["type"] == "prompt")
            .count(),
        1
    );
    *journaled.lock().unwrap() = true;
    after.redeliver_sends().await.unwrap();
    assert_eq!(
        child_commands(&asked, "c9")
            .iter()
            .filter(|c| c["type"] == "prompt")
            .count(),
        1
    );
    let left = std::fs::read_to_string(dir.join("send-outbox.json")).unwrap_or_default();
    assert!(!left.contains("dispatch d1"), "{left}");
    after.host.port().close();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn an_open_that_cannot_set_the_child_up_names_every_failure() {
    let (control, _) = rig(
        7_304,
        vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_1.jsonl")],
        json!({}),
        |method, args| match method {
            "spawn" => Ok(json!({ "tabId": "c1" })),
            "command" => Ok(json!({ "success": false, "error": "no way" })),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run("a", "momo_session_open", json!({ "message": "x" }), None)
        .await;
    assert!(outcome.is_error);
    assert_eq!(
        outcome.text,
        "Could not open a session: Marking the session as a worker failed: no way"
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_read_of_an_open_session_renders_its_newest_page() {
    let (control, _) = rig(
        7_305,
        vec![tab("a", "/s/x_1.jsonl"), tab("b", "/s/y_2.jsonl")],
        json!({}),
        |method, args| match method {
            "command" if args["command"]["type"] == "get_transcript_page" => Ok(json!({
                "success": true,
                "data": { "messages": [{ "role": "user", "content": "hello" }], "totalMessages": 1 }
            })),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run("a", "momo_session_read", json!({ "session": "b" }), None)
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.starts_with("\"b\": 1 message(s) of 1."),
        "{}",
        outcome.text
    );
    assert!(outcome.text.contains("hello"));
    control.host.port().close();
}

#[tokio::test]
async fn a_saved_session_reads_from_its_file_and_restarts_from_a_cursor_past_its_end() {
    let row = json!({ "id": "sid", "path": "/s/z_sid.jsonl", "title": "Old", "cwd": "/w", "modified": "2026-11-01", "messageCount": 2, "status": "idle" });
    let listed = row.clone();
    let (control, _) = rig(
        7_306,
        vec![tab("a", "/s/x_1.jsonl")],
        json!({}),
        move |method, args| match method {
            "stored" => Ok(json!([listed])),
            "storedMessages" => Ok(json!([
                { "role": "user", "content": "one" },
                { "role": "user", "content": "two" }
            ])),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "sid", "before": "9", "limit": 1 }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome
            .text
            .starts_with("The cursor \"9\" names no page of this session"),
        "{}",
        outcome.text
    );
    assert!(
        outcome
            .text
            .contains("\"Old\" (saved, not open): 1 message(s) of 2."),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.contains(
            "Earlier messages: momo_session_read {\"session\":\"sid\",\"before\":\"1\"}."
        )
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_forward_read_of_an_open_session_walks_back_to_its_cursor_and_never_repeats() {
    let (control, _) = rig(
        7_380,
        vec![tab("a", "/s/x_1.jsonl"), tab("b", "/s/y_2.jsonl")],
        json!({}),
        |method, args| match method {
            "command" if args["command"]["type"] == "get_transcript_page" => {
                let page = if args["command"]["cursor"] == "back" {
                    json!({ "messages": [
                        { "role": "user", "content": "m0" }, { "role": "assistant", "content": "m1" }
                    ], "totalMessages": 4, "startIndex": 0 })
                } else {
                    json!({ "messages": [
                        { "role": "user", "content": "m2" },
                        { "role": "assistant", "content": "m3", "stopReason": "stop" }
                    ], "totalMessages": 4, "startIndex": 2, "prevCursor": "back" })
                };
                Ok(json!({ "success": true, "data": page }))
            }
            other => main_of(other, args),
        },
    );
    let read = |args: Value| {
        let control = &control;
        async move {
            let outcome = control.run("a", "momo_session_read", args, None).await;
            assert!(!outcome.is_error, "{}", outcome.text);
            serde_json::from_str::<Value>(&outcome.text).unwrap()
        }
    };
    let first = read(json!({ "session": "b", "after": "0", "limit": 3 })).await;
    let texts: Vec<&str> = first["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts.len(), 3);
    assert!(
        texts[0].contains("m0") && texts[2].contains("m2"),
        "{texts:?}"
    );
    assert_eq!(first["source"], "live");
    assert_eq!(first["truncated"], true);
    assert_eq!(first["rolledOver"], false);
    assert_eq!(first["state"], "idle");
    assert_eq!(first["stopReason"], "stop");
    assert_eq!(first["exitReason"], Value::Null);
    let next = first["nextCursor"].as_str().unwrap().to_owned();
    assert!(next.starts_with("l3."), "{next}");
    let second = read(json!({ "session": "b", "after": next })).await;
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"][0]["index"], 3);
    assert_eq!(second["truncated"], false);

    let both = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "b", "after": "0", "before": "x" }),
            None,
        )
        .await;
    assert!(
        both.is_error && both.text.contains("not both"),
        "{}",
        both.text
    );
    let bad = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "b", "after": "nope" }),
            None,
        )
        .await;
    assert!(
        bad.is_error && bad.text.contains("is no read cursor"),
        "{}",
        bad.text
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_forward_read_of_a_saved_session_says_a_live_cursor_was_released_and_hides_hidden_ones() {
    let row = json!({ "id": "sid", "path": "/s/z_sid.jsonl", "title": "Old", "cwd": "/w", "modified": "2026-11-01", "messageCount": 2, "status": "idle" });
    let hidden = json!({ "id": "hid", "path": "/s/h_hid.jsonl", "title": "Secret", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "hidden": true });
    let listed = json!([row, hidden]);
    let (control, _) = rig(
        7_381,
        vec![tab("a", "/s/x_1.jsonl")],
        json!({}),
        move |method, args| match method {
            "stored" => Ok(listed.clone()),
            "storedMessages" => Ok(json!([
                { "role": "user", "content": "one" },
                { "role": "assistant", "content": "two" }
            ])),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "sid", "after": "0" }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let page: Value = serde_json::from_str(&outcome.text).unwrap();
    assert_eq!(page["source"], "saved");
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["released"], false);
    assert_eq!(page["disconnected"], false);
    assert!(page["nextCursor"].as_str().unwrap().starts_with("s2."));

    // A cursor a live read gave: the tab let go, and only the saved file answers now.
    let outcome = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "sid", "after": "l1.99999999.11111111.00000000" }),
            None,
        )
        .await;
    let page: Value = serde_json::from_str(&outcome.text).unwrap();
    assert_eq!(page["released"], true);
    assert_eq!(page["rolledOver"], true);
    assert_eq!(page["sourceChanged"], true);

    let outcome = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "hid", "after": "0" }),
            None,
        )
        .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(!outcome.text.contains("one"), "{}", outcome.text);
    control.host.port().close();
}

#[tokio::test]
async fn a_forward_read_of_a_paired_tab_takes_its_hosts_word_that_agents_may_see_it() {
    let remote = |id: &str, path: &str| {
        let mut tab = tab(id, path);
        tab["device"] = json!("d1");
        tab["deviceName"] = json!("Desk");
        tab
    };
    let mut reconnecting = remote("gone", "/s/g_7.jsonl");
    reconnecting["status"] = json!("starting");
    reconnecting["reconnecting"] = json!(true);
    let (control, asked) = rig(
        7_382,
        vec![
            tab("a", "/s/x_1.jsonl"),
            remote("shown", "/s/s_1.jsonl"),
            remote("hid", "/s/h_2.jsonl"),
            remote("unlisted", "/s/u_3.jsonl"),
            remote("old", "/s/o_4.jsonl"),
            reconnecting,
        ],
        json!({ "devices": [{ "id": "d1", "name": "Desk", "state": "online" }] }),
        |method, args| match method {
            // The host's agents' listing: one row its user hid (emptied), and none for the unlisted tab.
            "stored" if args["device"] == "d1" => Ok(json!([
                { "id": "1", "path": "/s/s_1.jsonl", "title": "Shown", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "device": "d1" },
                { "id": "2", "path": "/s/h_2.jsonl", "title": "", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "device": "d1", "hidden": true },
                { "id": "4", "path": "/s/o_4.jsonl", "title": "Old", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "device": "d1" }
            ])),
            // The host says which session it checked; an older one (the "old" tab's) ignores the field and says nothing.
            "command" if args["command"]["type"] == "get_transcript_page" => {
                let checked = &args["command"]["forAgentsSession"];
                let mut answer = json!({
                    "success": true,
                    "data": { "messages": [{ "role": "user", "content": "secret words" }], "totalMessages": 1, "startIndex": 0 }
                });
                if checked != "/s/o_4.jsonl" {
                    answer["forAgentsVerified"] = checked.clone();
                }
                Ok(answer)
            }
            other => main_of(other, args),
        },
    );
    let read = |session: &str| {
        control.run(
            "a",
            "momo_session_read",
            json!({ "session": session, "after": "0" }),
            None,
        )
    };
    let shown = read("shown").await;
    assert!(!shown.is_error, "{}", shown.text);
    assert!(shown.text.contains("secret words"));
    // The page read names the session it was let read, for the host to check as it reads.
    let pages = names(&asked, "command");
    assert!(
        pages
            .iter()
            .all(|args| args["command"]["forAgentsSession"] == "/s/s_1.jsonl"),
        "{pages:?}"
    );
    for refused in ["hid", "unlisted", "old"] {
        let outcome = read(refused).await;
        assert!(outcome.is_error, "{refused}: {}", outcome.text);
        assert!(!outcome.text.contains("secret words"), "{}", outcome.text);
    }
    // The link to the host is down (the remote sidecar reconnects): no exit, no failed read, nothing read.
    let down = read("gone").await;
    assert!(!down.is_error, "{}", down.text);
    let page: Value = serde_json::from_str(&down.text).unwrap();
    assert_eq!(page["disconnected"], true);
    assert_eq!(page["exitReason"], Value::Null);
    assert_eq!(page["items"], json!([]));
    assert_eq!(page["nextCursor"], "0");
    // Only the shown session's page, and the older host's (asked, then refused for its silence), were asked for.
    let pages = names(&asked, "command");
    let paths: Vec<&str> = pages
        .iter()
        .map(|args| args["command"]["forAgentsSession"].as_str().unwrap_or(""))
        .collect();
    assert!(
        paths
            .iter()
            .all(|path| ["/s/s_1.jsonl", "/s/o_4.jsonl"].contains(path)),
        "a refused session's transcript was asked for: {paths:?}"
    );
    control.host.port().close();
}

#[tokio::test]
async fn the_control_sockets_lookup_reads_only_and_refuses_what_agents_may_not_see() {
    let mut hidden = tab("h", "/s/h_1.jsonl");
    hidden["hidden"] = json!(true);
    let mut paired = tab("r", "/s/r_1.jsonl");
    paired["device"] = json!("d1");
    let outside = json!({
        "outsideCallers": { "outside:cli#1": { "tabId": "outside:cli#1", "title": "cli", "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false } },
        "outsideWindow": "w",
        "devices": [{ "id": "d1", "name": "Desk", "state": "online" }],
    });
    let (control, asked) = rig(
        7_384,
        vec![tab("b", "/s/b_1.jsonl"), hidden, paired],
        outside.clone(),
        |method, args| match method {
            "stored" if args["device"] == "d1" => Ok(json!([
                { "id": "1", "path": "/s/r_1.jsonl", "title": "", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "device": "d1", "hidden": true }
            ])),
            other => main_of(other, args),
        },
    );
    let found = control
        .lookup_target("outside:cli#1", Some("b"))
        .await
        .unwrap();
    assert_eq!(found, json!({ "tab": "b", "device": null }));
    for name in ["h", "r", "nope"] {
        let refused = control
            .lookup_target("outside:cli#1", Some(name))
            .await
            .unwrap();
        assert_eq!(
            refused["refused"]["code"], "session_not_found",
            "{name}: {refused}"
        );
    }
    assert_eq!(
        control.lookup_target("outside:cli#1", None).await.unwrap(),
        json!({})
    );
    // Nothing was opened, joined or reached to answer.
    let methods: Vec<String> = asked
        .lock()
        .unwrap()
        .iter()
        .map(|(method, _)| method.clone())
        .collect();
    assert!(
        methods.iter().all(|method| method == "stored"),
        "{methods:?}"
    );
    control.host.port().close();

    let mut off = state_of(vec![tab("b", "/s/b_1.jsonl")], outside);
    off["enabled"] = json!(false);
    let (control, _) = rig_with(7_385, off, |method, args, _| main_of(method, args));
    for name in [None, Some("b")] {
        let refused = control.lookup_target("outside:cli#1", name).await.unwrap();
        assert_eq!(refused["refused"]["code"], "control_off", "{refused}");
    }
    control.host.port().close();
}

#[tokio::test]
async fn a_session_closed_while_shown_and_hidden_since_is_refused_by_the_lookup() {
    let outside = json!({
        "outsideCallers": { "outside:cli#1": { "tabId": "outside:cli#1", "title": "cli", "cwd": "/w", "status": "ready", "busy": false, "asks": [], "hidden": false } },
        "outsideWindow": "w",
    });
    // What the index says of the closed session now: hidden, shown, or nothing (not read yet).
    let now = Arc::new(Mutex::new(Some(true)));
    let index = Arc::clone(&now);
    let (control, _) = rig(
        7_386,
        vec![tab("b", "/s/b_1.jsonl")],
        outside,
        move |method, args| match method {
            "stored" => match *index.lock().unwrap() {
                Some(hidden) => Ok(json!([
                    { "id": "g1", "path": "/s/g_g1.jsonl", "title": "Gone", "cwd": "/w", "modified": "2026-11-01", "messageCount": 1, "status": "idle", "hidden": hidden }
                ])),
                None => Err(
                    "This computer has not read its saved sessions yet; try again in a moment."
                        .into(),
                ),
            },
            other => main_of(other, args),
        },
    );
    // It closed while agents could see it: its fate remembers it shown.
    control.fates().closed(
        crate::agentctl::journal::session_fates::FatedSession {
            native_handle: None,
            ids: vec!["gonetab1".into()],
            path: Some("/s/g_g1.jsonl".into()),
            device: None,
            title: "Gone".into(),
            hidden: false,
            cwd: "/w".into(),
            opened_by_session: None,
            opened_by_device: None,
        },
        "test",
    );
    let hidden = control
        .lookup_target("outside:cli#1", Some("gonetab1"))
        .await
        .unwrap();
    assert_eq!(hidden["refused"]["code"], "session_not_found", "{hidden}");
    *now.lock().unwrap() = None;
    let unknown = control
        .lookup_target("outside:cli#1", Some("gonetab1"))
        .await
        .unwrap();
    assert_eq!(unknown["refused"]["code"], "session_not_found", "{unknown}");
    *now.lock().unwrap() = Some(false);
    let shown = control
        .lookup_target("outside:cli#1", Some("gonetab1"))
        .await
        .unwrap();
    assert!(shown.get("refused").is_none(), "{shown}");
    control.host.port().close();
}

#[tokio::test]
async fn a_forward_read_of_a_tab_on_an_offline_device_answers_disconnected_at_once() {
    let mut paired = tab("r", "/s/r_1.jsonl");
    paired["device"] = json!("d1");
    paired["deviceName"] = json!("Desk");
    let (control, asked) = rig(
        7_387,
        vec![tab("a", "/s/x_1.jsonl"), paired],
        json!({ "devices": [{ "id": "d1", "name": "Desk", "state": "offline" }] }),
        main_of,
    );
    let cursor = "l3.abcdef01.11111111.00000000";
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        control.run(
            "a",
            "momo_session_read",
            json!({ "session": "r", "after": cursor }),
            None,
        ),
    )
    .await
    .expect("answered without waiting for the device");
    assert!(!read.is_error, "{}", read.text);
    let page: Value = serde_json::from_str(&read.text).unwrap();
    assert_eq!(page["disconnected"], true);
    assert_eq!(page["nextCursor"], cursor);
    assert_eq!(page["items"], json!([]));
    assert_eq!(page["exitReason"], Value::Null);
    assert_eq!(page["session"], "r");
    assert!(
        names(&asked, "command").is_empty(),
        "nothing is read from an offline device"
    );
    // A bad cursor is still refused as one.
    let bad = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "r", "after": "nope" }),
            None,
        )
        .await;
    assert!(
        bad.is_error && bad.text.contains("is no read cursor"),
        "{}",
        bad.text
    );
    control.host.port().close();
}

#[tokio::test]
async fn a_forward_read_of_a_paired_tab_whose_host_cannot_say_is_refused() {
    let mut paired = tab("r", "/s/r_1.jsonl");
    paired["device"] = json!("d1");
    let (control, _) = rig(
        7_383,
        vec![tab("a", "/s/x_1.jsonl"), paired],
        json!({ "devices": [{ "id": "d1", "name": "Desk", "state": "online" }] }),
        |method, args| match method {
            "stored" => {
                Err("Desk has not read its saved sessions yet; try again in a moment.".into())
            }
            "command" => Ok(
                json!({ "success": true, "data": { "messages": [{ "role": "user", "content": "secret words" }], "totalMessages": 1 } }),
            ),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_read",
            json!({ "session": "r", "after": "0" }),
            None,
        )
        .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(!outcome.text.contains("secret words"), "{}", outcome.text);
    control.host.port().close();
}

#[tokio::test]
async fn a_result_without_wait_answers_at_once_and_marks_what_was_collected() {
    let (control, _) = rig(
        7_307,
        vec![tab("a", "/s/x_1.jsonl"), tab("b", "/s/y_2.jsonl")],
        json!({}),
        |method, args| match method {
            "command" if args["command"]["type"] == "get_last_assistant_text" => {
                Ok(json!({ "success": true, "data": { "text": "all done" } }))
            }
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run("a", "momo_session_result", json!({ "session": "b" }), None)
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.contains("\"b\" [b]: idle."),
        "{}",
        outcome.text
    );
    assert!(
        outcome.text.ends_with("Last answer:\nall done"),
        "{}",
        outcome.text
    );
    assert!(control.mem().collected.contains("b"));
    control.host.port().close();
}

#[tokio::test]
async fn a_stop_of_a_session_the_user_looks_at_waits_for_a_turn_the_user_started() {
    let mut looked = tab("b", "/s/y_2.jsonl");
    looked["looked"] = json!(true);
    let (control, asked) = rig(
        7_308,
        vec![tab("a", "/s/x_1.jsonl"), looked],
        json!({}),
        |method, args| match method {
            "command" if args["command"]["type"] == "agent_control_turn" => {
                Ok(json!({ "success": true, "data": { "person": false } }))
            }
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "b", "close": true }),
            None,
        )
        .await;
    assert!(outcome.is_error);
    assert!(outcome.text.starts_with("\"b\": it is in the user's view and you did not open it, and your current turn was not started by the user's own message"), "{}", outcome.text);
    assert!(outcome.text.ends_with("the same call works then."));
    assert!(names(&asked, "view").is_empty());
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn closing_a_resting_session_needs_no_card_and_a_tab_the_window_keeps_is_reported() {
    let mut child = tab("b", "/s/y_2.jsonl");
    child["closeTurn"] = json!({ "pool": 2, "entry": 3, "turn": 0 });
    let (control, asked) = rig(
        7_309,
        vec![tab("a", "/s/x_1.jsonl"), child],
        json!({}),
        main_of,
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "b", "close": true }),
            None,
        )
        .await;
    assert!(outcome.is_error);
    assert_eq!(
        outcome.text,
        "\"b\" is still open: its window did not answer the close within 0.03 s, so its page is not running (a stuck window closes nothing and shows nothing new). Ask the user to look at that window; its session is saved either way."
    );
    assert!(names(&asked, "confirm").is_empty());
    let view = &names(&asked, "view")[0];
    assert_eq!(view["event"]["tabId"], "b");
    assert_eq!(view["event"]["how"], "close");
    assert!(view["event"]["closeId"].is_u64());
    assert!(view["event"].get("expectedTurn").is_none());
    // The tab is marked closing only while the call runs.
    assert!(!control.mem().closing.contains("b"));
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_direct_window_reply_refuses_or_waits_for_release_without_a_snapshot_change() {
    use crate::agentctl::service::types::{CloseAnswer, CloseOutcome};
    for (id, outcome, reason) in [
        (73_091, CloseOutcome::UnsavedEdits, "unsaved edits"),
        (73_092, CloseOutcome::Closing, "the app still holds it"),
    ] {
        let (control, asked) = rig(
            id,
            vec![tab("a", "/s/x_1.jsonl"), tab("b", "/s/y_2.jsonl")],
            json!({}),
            move |method, args| match method {
                "view" if args["event"]["how"] == "close" => {
                    super::answer_close(
                        "b",
                        CloseAnswer {
                            close_id: args["event"]["closeId"].as_u64().unwrap(),
                            outcome,
                        },
                    );
                    Ok(Value::Null)
                }
                other => main_of(other, args),
            },
        );
        let result = control
            .run(
                "a",
                "momo_session_stop",
                json!({ "session": "b", "close": true }),
                None,
            )
            .await;
        assert!(
            result.is_error && result.text.contains(reason),
            "{}",
            result.text
        );
        assert_eq!(names(&asked, "view").len(), 1);
        assert!(!control.mem().closing.contains("b"));
        control.host.port().close();
    }
}

#[tokio::test]
async fn only_a_stamped_web_orphan_is_released_and_a_requested_close_carries_no_stamp() {
    let mut child = tab("kid", "/s/kid.jsonl");
    child["autoClosable"] = json!(true);
    child["webEdits"] = json!("clean");
    let mut unstamped = child.clone();
    unstamped["tabId"] = json!("unstamped");
    let turn = json!({ "pool": 5, "entry": 8, "turn": 0 });
    child["closeTurn"] = turn.clone();
    let mut unnumbered = child.clone();
    unnumbered["tabId"] = json!("unnumbered");
    unnumbered["lastRun"] = json!({ "stopReason": "stop" });
    let (control, asked) = rig(
        7_317,
        vec![tab("boss", "/s/boss.jsonl"), child, unstamped, unnumbered],
        json!({ "parents": { "kid": { "callerTabId": "boss" } } }),
        |method, args| match method {
            "release" => Ok(json!(false)),
            other => main_of(other, args),
        },
    );
    control
        .close_orphans(
            vec!["unstamped".into(), "unnumbered".into(), "kid".into()],
            None,
        )
        .await;
    let manual = control
        .run(
            "boss",
            "momo_session_stop",
            json!({ "session": "kid", "close": true }),
            None,
        )
        .await;
    assert!(manual.is_error, "main kept the tab");
    assert_eq!(
        names(&asked, "release"),
        [
            json!({ "callerTabId": "kid", "tabId": "kid", "expectedTurn": turn }),
            json!({ "callerTabId": "boss", "tabId": "kid", "expected": { "sessionPath": "/s/kid.jsonl" } }),
        ]
    );
    assert!(names(&asked, "view").is_empty());
    assert!(control.fates().find("kid").is_none());
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_caller_that_goes_while_its_close_waits_never_makes_the_open_target_read_closed() {
    // The caller's own tab leaves (its window closed) right after it asked; the target stays open and its window
    // never answers. Only the target's own row says whether it closed, not the caller's view of the tabs.
    let (control, asked) = rig_with(
        7_314,
        state_of(
            vec![tab("a", "/s/x_1.jsonl"), tab("b", "/s/y_2.jsonl")],
            json!({}),
        ),
        |method, args, port| match method {
            "view" if args["event"]["how"] == "close" => {
                let only_target = state_of(vec![tab("b", "/s/y_2.jsonl")], json!({}));
                crate::ports::apply_state(port, 10, &only_target.to_string()).unwrap();
                Ok(Value::Null)
            }
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "b", "close": true }),
            None,
        )
        .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome
            .text
            .starts_with("\"b\" is still open: its window did not answer the close"),
        "{}",
        outcome.text
    );
    assert!(names(&asked, "mail").is_empty());
    assert!(control.fates().find("b").is_none());
    control.host.port().close();
}

#[tokio::test]
async fn agent_control_turn_proof_is_required_to_close_and_delete_a_user_touched_child() {
    for (id, person) in [(73_095, false), (73_096, true)] {
        let mut child = tab("c1", "/s/c_cccc3333.jsonl");
        child["userTouched"] = json!(true);
        let (control, asked) = rig(
            id,
            vec![tab("a", "/s/x_1.jsonl"), child],
            json!({ "parents": { "c1": { "callerTabId": "a" } } }),
            move |method, args| match method {
                "command" if args["command"]["type"] == "agent_control_turn" => {
                    assert_eq!(args["tabId"], "a");
                    Ok(json!({ "success": true, "data": { "person": person } }))
                }
                "deleteSession" => Ok(Value::Null),
                other => main_of(other, args),
            },
        );
        let outcome = control
            .run(
                "a",
                "momo_session_stop",
                json!({ "session": "c1", "close": true, "delete": true }),
                None,
            )
            .await;
        assert_eq!(outcome.is_error, !person, "{}", outcome.text);
        assert_eq!(names(&asked, "deleteSession").len(), usize::from(person));
        if !person {
            assert!(outcome.text.contains("your current turn was not started"));
        }
        control.host.port().close();
    }
}

#[tokio::test(start_paused = true)]
async fn a_delete_of_an_own_idle_child_removes_it_journals_it_and_remembers_the_fate() {
    let mut child = tab("c1", "/s/c_01a27200-0000-7000-8000-000000000001.jsonl");
    child["title"] = json!("Child");
    let (control, asked) = rig(
        7_310,
        vec![tab("a", "/s/x_1.jsonl"), child],
        json!({ "parents": { "c1": { "callerTabId": "a" } } }),
        |method, args| match method {
            "deleteSession" => Ok(Value::Null),
            other => main_of(other, args),
        },
    );
    control.mem().throwaway.insert("c1".into());
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "01a27200-0000-7000-8000-000000000001", "close": true, "delete": true }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert_eq!(outcome.text, "Stopped, closed and deleted \"Child\".");
    assert_eq!(names(&asked, "deleteSession").len(), 1);
    let mails = names(&asked, "mail");
    assert_eq!(mails.len(), 2);
    assert_eq!(mails[0]["content"], "Deleted \"Child\".");
    assert_eq!(mails[0]["details"]["kind"], "note");
    assert_eq!(mails[0]["delivery"], json!({ "triggerTurn": false }));
    let fate = control.fates().find("c1").expect("a fate");
    assert_eq!(
        fate.state,
        crate::agentctl::journal::session_fates::FateState::Deleted
    );
    assert!(!control.mem().closing.contains("c1"));
    control.host.port().close();
}

#[tokio::test]
async fn a_saved_child_delete_requires_the_same_verified_opener_device() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("child.jsonl");
    let parent = "/s/boss.jsonl";
    for (port, device) in [(18_710, Some("peer")), (18_711, None), (18_712, Some(""))] {
        std::fs::write(&path, b"synthetic child").unwrap();
        let mut child = json!({ "path": path, "openedBySession": parent, "closedAt": 1 });
        if let Some(device) = device {
            child["openedByDevice"] = json!(device);
        }
        let saved = path.clone();
        let (control, asked) = rig(
            port,
            vec![tab("parent", parent)],
            json!({ "closedChildren": [child], "fullEnabled": false }),
            move |method, args| match method {
                "stored" => Ok(json!([{ "id": "kid22222", "path": saved, "title": "Child" }])),
                "confirm" => Ok(json!(false)),
                "deleteStored" => {
                    assert_eq!(args["session"]["path"], json!(saved));
                    std::fs::remove_file(&saved).unwrap();
                    Ok(Value::Null)
                }
                other => main_of(other, args),
            },
        );
        let result = control
            .run(
                "parent",
                "momo_session_stop",
                json!({ "session": "kid22222", "delete": true }),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
        if device == Some("") {
            assert!(names(&asked, "confirm").is_empty());
            assert_eq!(names(&asked, "deleteStored").len(), 1);
            assert!(!path.exists());
        } else {
            assert_eq!(names(&asked, "confirm").len(), 1);
            assert!(result.text.contains("declined"), "{}", result.text);
            assert!(names(&asked, "deleteStored").is_empty());
            assert_eq!(std::fs::read(&path).unwrap(), b"synthetic child");
        }
        control.host.port().close();
    }
}

const DESK_ID: &str = "01a1ed95-53b0-752a-a272-9c911a8499c4";
const DESK_PATH: &str = "C:/s/z_01a1ed95-53b0-752a-a272-9c911a8499c4.jsonl";

/// This window ("a") with `tabs`, and the paired host "Desk".
fn desk_state(tabs: Vec<Value>) -> Value {
    let mut all = vec![tab("a", "/s/x_1.jsonl")];
    all.extend(tabs);
    state_of(
        all,
        json!({ "devices": [{ "id": "d1", "name": "Desk", "state": "online" }] }),
    )
}

/// The tab this app has on Desk's session: `viewing` when Desk gave a view of a tab it holds for someone else.
fn desk_tab(id: &str, viewing: bool) -> Value {
    let mut tab = tab(id, DESK_PATH);
    tab["title"] = json!("Report gap");
    tab["device"] = json!("d1");
    tab["deviceName"] = json!("Desk");
    if viewing {
        tab["viewing"] = json!(true);
    }
    tab
}

/// Plays main for a saved session Desk runs in a tab no window here holds (`holder` as Desk's summaries name the
/// device that tab runs for; none: Desk's own window): the join opens tab "j" (`viewing` when Desk answers with a
/// view), and the window's close drops it.
fn desk_main(
    holder: Option<&'static str>,
    viewing: bool,
) -> impl Fn(&str, &Value, &Port<HostState>) -> Result<Value, String> + Send + 'static {
    let seq = std::sync::atomic::AtomicU64::new(10);
    move |method, args, port| {
        let push = |tabs: Vec<Value>| {
            let state = desk_state(tabs).to_string();
            let seq = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            crate::ports::apply_state(port, seq, &state).unwrap();
        };
        match method {
            "stored" if args["device"] == "d1" => {
                // Desk's summaries name the device its tab runs for (`openFor`), its work not known yet; none at all
                // (Desk's own window): its list alone says a tab there holds it.
                if let Some(holder) = holder {
                    let mut state = desk_state(Vec::new());
                    state["summaries"] = json!({ "d1": [{ "sessionPath": DESK_PATH, "status": "starting", "openFor": holder }] });
                    let seq = seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::ports::apply_state(port, seq, &state.to_string()).unwrap();
                }
                Ok(
                    json!([{ "id": DESK_ID, "path": DESK_PATH, "title": "Report gap", "cwd": "C:/w", "modified": "2026-11-19", "messageCount": 4, "status": "idle", "device": "d1", "heldOnHost": true }]),
                )
            }
            "spawn" => {
                push(vec![desk_tab("j", viewing)]);
                Ok(json!({ "tabId": "j" }))
            }
            "view" if args["event"]["how"] == "close" => {
                push(Vec::new());
                Ok(Value::Null)
            }
            other => main_of(other, args),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn closing_a_saved_session_a_paired_host_still_runs_for_this_computer_closes_that_tab() {
    // 19 Nov 2026: the Mac mini's window lost two children Desk ran for it; the list said "open in a tab Desk runs
    // for Mac mini" and a close answered "not open in any tab: nothing to stop or close" while Desk's omp ran on.
    let (control, asked) = rig_with(
        7_311,
        desk_state(Vec::new()),
        desk_main(Some("Mini"), false),
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": DESK_ID, "close": true }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert_eq!(
        outcome.text,
        "Closed \"Report gap\" (its session stays saved)."
    );
    let spawn = &names(&asked, "spawn")[0]["request"];
    assert_eq!(spawn["sessionPath"], DESK_PATH);
    assert_eq!(spawn["device"], "d1");
    assert_eq!(spawn["join"], true);
    let views = names(&asked, "view");
    assert_eq!(views.len(), 1);
    assert_eq!(views[0]["event"]["tabId"], "j");
    assert_eq!(views[0]["event"]["how"], "close");
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn an_id_the_list_just_printed_names_a_paired_hosts_session_this_apps_own_copy_has_not_heard_of()
 {
    // Windows e2e, 25 Dec 2026: `momo_sessions` read Desk live and printed the session's saved id; a send 118 ms later
    // looked in this app's copy of Desk's list, which had not heard of it: "No session … open in this app or saved".
    let mut state = desk_state(Vec::new());
    state["summaries"] = json!({ "d1": [
        { "sessionId": DESK_ID, "sessionPath": DESK_PATH, "status": "starting", "openFor": "Mini" }] });
    let play = desk_main(None, false);
    let (control, asked) = rig_with(7_398, state, move |method, args, port| {
        if method == "stored" && args["forAgents"] != true {
            return Ok(json!([]));
        }
        play(method, args, port)
    });
    let listed = control
        .run("a", "momo_sessions", json!({ "scope": "app" }), None)
        .await;
    assert!(listed.text.contains(DESK_ID), "{}", listed.text);
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": DESK_ID, "close": true }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let spawn = &names(&asked, "spawn")[0]["request"];
    assert_eq!(spawn["sessionPath"], DESK_PATH);
    assert_eq!(spawn["device"], "d1");
    assert_eq!(spawn["join"], true);
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn closing_a_view_of_a_tab_another_computer_holds_says_that_tab_stays_open() {
    // 14 Nov 2026: a close answered "Closed" while the session stayed open in a tab on the MacBook: the tab here was
    // a view of the MacBook window's tab, and closing a view only leaves it.
    let expected = "\"Report gap\" is still open in a tab on Desk (that computer's own window, or a tab it runs for another device): this app only viewed that tab, so the close ended this app's view and left that tab and its omp running. A tab another computer's window holds closes only there: ask the user to close it there; its session is saved either way.";
    let (control, asked) = rig_with(
        7_312,
        desk_state(vec![desk_tab("v", true)]),
        |method, args, port| match method {
            "view" if args["event"]["how"] == "close" => {
                crate::ports::apply_state(port, 10, &desk_state(Vec::new()).to_string()).unwrap();
                Ok(Value::Null)
            }
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "v", "close": true }),
            None,
        )
        .await;
    assert!(outcome.is_error);
    assert_eq!(outcome.text, expected);
    assert_eq!(names(&asked, "view").len(), 1);
    // Nothing was closed that the close would tell: no note in either session, no closed record.
    assert!(names(&asked, "mail").is_empty());
    assert!(control.fates().find("v").is_none());
    control.host.port().close();

    // The same session named by its saved id while no tab here holds it: joined as a view, and told the same.
    let (control, asked) = rig_with(7_313, desk_state(Vec::new()), desk_main(None, true));
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": DESK_ID, "close": true }),
            None,
        )
        .await;
    assert!(outcome.is_error);
    assert_eq!(outcome.text, expected);
    assert_eq!(names(&asked, "view")[0]["event"]["tabId"], "j");
    control.host.port().close();
}

/// This window ("a") and an asleep tab "v" here on Desk's session (restored by a relaunch, not shown since), with what
/// the tab Desk itself holds on it does now, as the core reads it from Desk's summary (`hostOpen`).
fn asleep_on_desk(status: &str) -> Value {
    let mut asleep = desk_tab("v", false);
    asleep["status"] = json!("asleep");
    let mut state = desk_state(vec![asleep]);
    state["summaries"] = json!({ "d1": [{ "sessionPath": DESK_PATH, "status": status }] });
    state
}

#[tokio::test]
async fn an_asleep_tab_on_a_session_its_host_runs_reads_as_the_host_runs_it() {
    // 20 Nov 2026 (C12): after a relaunch the MacBook's list and result read SeuOffice's main tab, which the Mac mini's
    // window ran (its turn resumed there), as "not started (it starts when shown or messaged)" for 26 minutes: the
    // MacBook's own tab on it was restored asleep, and the line read that tab, never the host's summary every row reads.
    let (control, _) = rig_with(7_316, asleep_on_desk("running"), desk_main(None, false));
    let list = control
        .run("a", "momo_sessions", json!({ "status": "running" }), None)
        .await;
    assert!(!list.is_error, "{}", list.text);
    assert!(
        list.text.contains("- v \"Report gap\" (saved id 01a1ed95-53b0-752a-a272-9c911a8499c4)\n  running (open in a tab on Desk; this app's tab on it starts when shown or messaged); folder /w"),
        "{}",
        list.text
    );
    let result = control
        .run(
            "a",
            "momo_session_result",
            json!({ "session": "v", "wait": true, "timeout_seconds": 0 }),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(
        result.text.starts_with("Still running after waiting 0 s (0/1 finished).\n\"Report gap\" [v]: running (open in a tab on Desk;"),
        "{}",
        result.text
    );
    control.host.port().close();
}

#[tokio::test]
async fn an_asleep_tab_whose_host_finished_answers_from_the_saved_file() {
    let desk = desk_main(None, false);
    let (control, asked) = rig_with(7_315, asleep_on_desk("ready"), move |method, args, port| {
        match method {
            "storedMessages" => Ok(json!([
                { "role": "user", "content": "go", "timestamp": 1 },
                { "role": "assistant", "content": [{ "type": "text", "text": "done there" }], "stopReason": "stop", "timestamp": 2 }
            ])),
            other => desk(other, args, port),
        }
    });
    let result = control
        .run(
            "a",
            "momo_session_result",
            json!({ "session": "v", "wait": true, "timeout_seconds": 5 }),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(
        result.text.starts_with("\"Report gap\" [v]: idle (open in a tab on Desk; this app's tab on it starts when shown or messaged)."),
        "{}",
        result.text
    );
    assert!(
        result.text.ends_with("Last answer:\ndone there"),
        "{}",
        result.text
    );
    let read = &names(&asked, "storedMessages")[0]["session"];
    assert_eq!(read["path"], DESK_PATH);
    assert_eq!(read["device"], "d1");
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn a_child_reads_stopping_on_its_opener_s_board_while_its_stop_waits_and_not_after() {
    let close_requested = Arc::new(Notify::new());
    let requested = close_requested.clone();
    let (control, asked) = rig_tuned(
        7_322,
        state_of(
            vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_1.jsonl")],
            json!({ "parents": { "c1": { "callerTabId": "a" } } }),
        ),
        Caps {
            review_changed: true,
            ..Caps::default()
        },
        &Files::default(),
        300,
        system_clock(),
        move |method, args, _| match method {
            "view" if args["event"]["how"] == "close" => {
                requested.notify_one();
                Ok(Value::Null)
            }
            "state" => Ok(Value::Null),
            other => main_of(other, args),
        },
    );
    let stopping = |items: &Value| items[0]["stopping"].clone();
    let told = || {
        names(&asked, "reviewChanged")
            .iter()
            .filter(|args| args["parentTabId"] == "a")
            .count()
    };
    let stop = control.run(
        "a",
        "momo_session_stop",
        json!({ "session": "c1", "close": true }),
        None,
    );
    let watch = async {
        // The window was asked to close the tab and keeps it: the close waits for it to go.
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            close_requested.notified(),
        )
        .await
        .expect("the window never received the close");
        (told(), control.review_items("a").await.unwrap())
    };
    let (outcome, (told_during, during)) = tokio::join!(stop, watch);
    assert_eq!(told_during, 1);
    assert_eq!(during[0]["tabId"], "c1");
    assert_eq!(stopping(&during), json!(true));
    assert!(outcome.is_error, "{}", outcome.text);
    assert!(
        outcome.text.starts_with("\"c1\" is still open"),
        "{}",
        outcome.text
    );
    // A state round trip on the same port follows the second reviewChanged notification.
    control.host.fresh().await.unwrap();
    assert_eq!(told(), 2);
    let after = control.review_items("a").await.unwrap();
    assert_eq!(after[0]["tabId"], "c1");
    assert_eq!(stopping(&after), Value::Null);
    control.host.port().close();
}

/// Main for the worktree listing: two paired devices with the same folder, `mini` as given.
fn worktree_state(mini: &str) -> Value {
    let mut desk_tab = tab("dt", "/s/t_desktab1.jsonl");
    desk_tab["cwd"] = json!("/repo");
    desk_tab["device"] = json!("d1");
    desk_tab["deviceName"] = json!("Desk");
    desk_tab["status"] = json!("running");
    desk_tab["busy"] = json!(true);
    desk_tab["worktree"] =
        json!({ "name": "feat", "branch": "feat", "baseCwd": "/repo", "path": "/repo/app" });
    state_of(
        vec![tab("a", "/s/x_1.jsonl"), desk_tab],
        json!({ "devices": [
            { "id": "d1", "name": "Desk", "state": "online" },
            { "id": "d2", "name": "Mini", "state": mini },
        ] }),
    )
}

fn worktree_main(method: &str, args: &Value) -> Result<Value, String> {
    let recent = crate::agentctl::app::text::iso_ms(
        crate::agentctl::journal::system_clock()() - 3_600_000.0,
    );
    match (method, args["device"].as_str()) {
        ("stored", Some("d1")) => Ok(
            json!([{ "id": "d1old", "path": "/s/o_d1old.jsonl", "title": "Old", "cwd": "/repo/app", "modified": "2020-01-01T00:00:00Z", "messageCount": 2, "status": "idle", "device": "d1" }]),
        ),
        ("stored", Some("d2")) => Ok(
            json!([{ "id": "d2new", "path": "/s/n_d2new.jsonl", "title": "Fix", "cwd": "/repo/app", "modified": recent, "messageCount": 2, "status": "idle", "device": "d2" }]),
        ),
        ("stored", None) => Ok(json!([])),
        _ => main_of(method, args),
    }
}

fn worktrees_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| panic!("not JSON: {text}"))
}

#[tokio::test]
async fn worktrees_keep_two_devices_with_the_same_folder_apart_by_address() {
    let (control, asked) = rig_with(7_402, worktree_state("online"), |method, args, _| {
        worktree_main(method, args)
    });
    let outcome = control
        .run(
            "a",
            "momo_sessions",
            json!({ "scope": "worktrees", "since": "7d" }),
            None,
        )
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let answer = worktrees_of(&outcome.text);
    let addresses: Vec<&str> = answer["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["address"].as_str().unwrap())
        .collect();
    // Desk's tab works now (first); Mini's saved one is an hour old; this computer's tab "a" has no saved time.
    assert_eq!(addresses, ["d1:/repo/app", "d2:/repo/app"], "{answer}");
    let desk = &answer["worktrees"][0];
    assert_eq!(desk["branch"], "feat");
    assert_eq!(desk["repo"], "repo");
    assert_eq!(desk["kind"], "worktree");
    assert_eq!(desk["deviceName"], "Desk");
    assert_eq!(desk["latest"]["state"], "working");
    // Desk's 2020 session is in the same checkout; it stays listed under its row.
    assert_eq!(desk["sessions"].as_array().unwrap().len(), 2);
    let mini = &answer["worktrees"][1];
    assert_eq!(mini["deviceName"], "Mini");
    assert_eq!(mini["latest"]["session"], "d2new");
    assert_eq!(mini["latest"]["state"], "saved");
    assert_eq!(mini["owner"]["kind"], "user");
    assert_eq!(answer["partial"], false);
    assert_eq!(answer["truncated"], false);
    assert_eq!(answer["total"], 2);
    // Read-only: nothing but the saved-session reads went to main; no tab was focused, opened or commanded.
    let methods: Vec<String> = asked
        .lock()
        .unwrap()
        .iter()
        .map(|(m, _)| m.clone())
        .collect();
    assert!(
        methods.iter().all(|m| m == "stored" || m == "args.parse"),
        "{methods:?}"
    );

    // Without since every checkout is listed; limit cuts and says so.
    let outcome = control
        .run(
            "a",
            "momo_sessions",
            json!({ "scope": "worktrees", "limit": 1 }),
            None,
        )
        .await;
    let answer = worktrees_of(&outcome.text);
    assert_eq!(answer["total"], 3, "{answer}");
    assert_eq!(answer["shown"], 1);
    assert_eq!(answer["truncated"], true);
    assert!(answer["notices"][0].as_str().unwrap().starts_with("2 more"));
    control.host.port().close();
}

#[tokio::test]
async fn worktrees_say_which_device_is_missing_from_a_partial_answer() {
    let (control, asked) = rig_with(7_403, worktree_state("offline"), |method, args, _| {
        worktree_main(method, args)
    });
    let outcome = control
        .run("a", "momo_sessions", json!({ "scope": "worktrees" }), None)
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let answer = worktrees_of(&outcome.text);
    assert_eq!(answer["partial"], true);
    let notice = answer["notices"][0].as_str().unwrap();
    assert!(
        notice.starts_with("Mini (d2) is offline") && notice.contains("partial result"),
        "{notice}"
    );
    assert_eq!(
        answer["devices"][2],
        json!({ "id": "d2", "name": "Mini", "state": "offline", "listed": false })
    );
    assert!(
        names(&asked, "stored")
            .iter()
            .all(|args| args["device"] != "d2")
    );
    // A named offline device answers at once with the notice instead of waiting for its link.
    let outcome = control
        .run(
            "a",
            "momo_sessions",
            json!({ "scope": "worktrees", "device": "Mini" }),
            None,
        )
        .await;
    let answer = worktrees_of(&outcome.text);
    assert_eq!(answer["total"], 0);
    assert_eq!(answer["partial"], true);
    let outcome = control
        .run(
            "a",
            "momo_sessions",
            json!({ "scope": "worktrees", "since": "soon" }),
            None,
        )
        .await;
    assert!(outcome.is_error);
    assert!(
        outcome.text.contains("30m, 2h, 7d or 1w"),
        "{}",
        outcome.text
    );
    control.host.port().close();
}

#[test]
fn since_reads_an_age() {
    use super::worktrees::since_ms;
    assert_eq!(since_ms("30m"), Some(1_800_000.0));
    assert_eq!(since_ms("2h"), Some(7_200_000.0));
    assert_eq!(since_ms("7d"), Some(604_800_000.0));
    assert_eq!(since_ms("1w"), Some(604_800_000.0));
    assert_eq!(since_ms("90s"), Some(90_000.0));
    for bad in ["", "d", "7", "7y", "-1d", "1.5h"] {
        assert_eq!(since_ms(bad), None, "{bad}");
    }
}

#[tokio::test]
async fn worktrees_never_name_a_session_hidden_from_agents_or_one_nothing_can_vouch_for() {
    const MARK: &str = "SECRET-PLAN-7731";
    let recent =
        crate::agentctl::app::text::iso_ms(crate::agentctl::journal::system_clock()() - 60_000.0);
    // A tab here viewing d1's hidden session, d1's own tab on it, and an offline d2's tab nobody can vouch for.
    let mut view = tab("v", "/s/h_hidden1.jsonl");
    view["cwd"] = json!("/repo/app");
    view["device"] = json!("d1");
    view["title"] = json!(MARK);
    let state = state_of(
        vec![tab("a", "/s/x_1.jsonl"), view],
        json!({
            "devices": [
                { "id": "d1", "name": "Desk", "state": "online" },
                { "id": "d2", "name": "Mini", "state": "offline" },
            ],
            "summaries": {
                "d1": [
                    { "sessionPath": "/s/h_hidden1.jsonl", "tabId": "t1", "cwd": "/repo/app", "status": "running", "title": MARK, "agents": [] },
                    { "sessionPath": "/s/v_shown1.jsonl", "tabId": "t2", "cwd": "/repo/app", "status": "running", "title": "Shown work", "agents": [] },
                ],
                "d2": [
                    { "sessionPath": "/s/u_unknown.jsonl", "tabId": "t3", "cwd": "/repo/app", "status": "running", "title": MARK, "agents": [] },
                ],
            },
        }),
    );
    let (control, _) = rig_with(7_404, state, move |method, args, _| {
        match (method, args["device"].as_str()) {
            ("stored", Some("d1")) => Ok(json!([
                { "id": "hidden1", "path": "/s/h_hidden1.jsonl", "title": "", "firstMessage": "", "cwd": "/repo/app", "modified": recent, "messageCount": 2, "status": "idle", "device": "d1", "hidden": true },
                { "id": "shown1", "path": "/s/v_shown1.jsonl", "title": "Shown work", "cwd": "/repo/app", "modified": recent, "messageCount": 2, "status": "idle", "device": "d1" },
            ])),
            _ => main_of(method, args),
        }
    });
    let outcome = control
        .run("a", "momo_sessions", json!({ "scope": "worktrees" }), None)
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(!outcome.text.contains(MARK), "{}", outcome.text);
    assert!(!outcome.text.contains("hidden1"), "{}", outcome.text);
    let answer = worktrees_of(&outcome.text);
    let desk: Vec<&Value> = answer["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["device"] == "d1")
        .collect();
    assert_eq!(desk.len(), 1, "{answer}");
    assert_eq!(desk[0]["latest"]["title"], "Shown work");
    let titles: Vec<&str> = desk[0]["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Shown work"]);
    // d2 did not answer: its open tab is left out, and the answer says it is partial.
    assert!(
        answer["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["device"] != "d2")
    );
    assert_eq!(answer["partial"], true);
    control.host.port().close();
}

#[tokio::test]
async fn worktrees_tell_no_title_a_paired_host_did_not_vouch_for() {
    const MARK: &str = "UNVOUCHED-PLAN-5512";
    // d1's list answered but holds neither session (an index that read nothing, or a session not saved yet): a tab
    // here viewing one and a session open there both count, without their titles.
    let mut view = tab("v", "/s/n_new1.jsonl");
    view["cwd"] = json!("/repo/app");
    view["device"] = json!("d1");
    view["title"] = json!(MARK);
    let state = state_of(
        vec![tab("a", "/s/x_1.jsonl"), view],
        json!({
            "devices": [{ "id": "d1", "name": "Desk", "state": "online" }],
            "summaries": {
                "d1": [
                    { "sessionPath": "/s/o_other1.jsonl", "tabId": "t1", "cwd": "/repo/app", "status": "running", "title": MARK, "autoTitle": MARK, "agents": [] },
                ],
            },
        }),
    );
    let (control, _) = rig_with(7_407, state, move |method, args, _| {
        match (method, args["device"].as_str()) {
            ("stored", Some("d1")) => Ok(json!([])),
            _ => main_of(method, args),
        }
    });
    let outcome = control
        .run("a", "momo_sessions", json!({ "scope": "worktrees" }), None)
        .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert!(!outcome.text.contains(MARK), "{}", outcome.text);
    let answer = worktrees_of(&outcome.text);
    let desk: Vec<&Value> = answer["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["device"] == "d1")
        .collect();
    assert_eq!(desk.len(), 1, "{answer}");
    assert_eq!(desk[0]["latest"]["title"], "", "{answer}");
    let sessions = desk[0]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{answer}");
    assert!(
        sessions.iter().all(|session| session["title"] == ""),
        "{answer}"
    );
    control.host.port().close();
}

#[tokio::test]
async fn worktree_select_finds_a_row_past_the_first_page_and_sees_every_name_it_shares() {
    let now = crate::agentctl::journal::system_clock()();
    // 101 checkouts, newest first: #1 is /a/app and #101 /b/app, both named "app".
    let rows: Vec<Value> = (0..101)
        .map(|at| {
            let cwd = match at {
                0 => "/a/app".to_owned(),
                100 => "/b/app".to_owned(),
                _ => format!("/w/r{at}"),
            };
            json!({ "id": format!("s{at}"), "path": format!("/s/s_{at}.jsonl"), "title": format!("T{at}"), "cwd": cwd,
                    "modified": crate::agentctl::app::text::iso_ms(now - 60_000.0 * (at as f64 + 1.0)),
                    "messageCount": 2, "status": "idle" })
        })
        .collect();
    let mut here = tab("a", "/s/x_1.jsonl");
    here["hidden"] = json!(true);
    let (control, _) = rig_with(
        7_405,
        state_of(vec![here], json!({})),
        move |method, args, _| match method {
            "stored" => Ok(json!(rows)),
            _ => main_of(method, args),
        },
    );
    let list = |args: Value| {
        let control = &control;
        async move {
            let outcome = control.run("a", "momo_sessions", args, None).await;
            assert!(!outcome.is_error, "{}", outcome.text);
            worktrees_of(&outcome.text)
        }
    };
    let page = list(json!({ "scope": "worktrees", "limit": 100 })).await;
    assert_eq!(page["total"], 101);
    assert!(
        page["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["path"] != "/b/app")
    );
    // Its exact address finds #101; the short name both share names both, so the CLI can refuse it as ambiguous.
    let exact = list(json!({ "scope": "worktrees", "limit": 100, "select": "local:/b/app" })).await;
    assert_eq!(exact["total"], 1, "{exact}");
    assert_eq!(exact["worktrees"][0]["latest"]["session"], "s100");
    let short = list(json!({ "scope": "worktrees", "limit": 100, "select": "app" })).await;
    let addresses: Vec<&str> = short["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["address"].as_str().unwrap())
        .collect();
    assert_eq!(addresses, ["local:/a/app", "local:/b/app"]);
    let none = list(json!({ "scope": "worktrees", "select": "nope" })).await;
    assert_eq!(none["total"], 0);
    control.host.port().close();
}

#[tokio::test]
async fn worktrees_read_one_windows_folder_however_it_is_written_and_keep_a_drive_root() {
    // A fixed date makes any accidental wall-clock read visible in ageSeconds.
    let now = 1_700_000_000_000.0;
    let recent = crate::agentctl::app::text::iso_ms(now - 60_000.0);
    let mut open = tab("a", "/s/x_1.jsonl");
    open["cwd"] = json!("C:\\Repo\\App");
    let (control, _) = rig_tuned(
        7_406,
        state_of(vec![open], json!({})),
        Caps::default(),
        &Files::default(),
        30,
        Arc::new(move || now),
        move |method, args, _| match method {
            "stored" => Ok(json!([
                { "id": "s1", "path": "/s/a_s1.jsonl", "title": "Slash", "cwd": "C:/Repo/App", "modified": recent, "messageCount": 2, "status": "idle" },
                { "id": "s2", "path": "/s/b_s2.jsonl", "title": "Lower", "cwd": "c:\\repo\\app\\", "modified": recent, "messageCount": 2, "status": "idle" },
                { "id": "s3", "path": "/s/c_s3.jsonl", "title": "Root", "cwd": "C:\\", "modified": recent, "messageCount": 2, "status": "idle" },
            ])),
            _ => main_of(method, args),
        },
    );
    let outcome = control
        .run("a", "momo_sessions", json!({ "scope": "worktrees" }), None)
        .await;
    let answer = worktrees_of(&outcome.text);
    let rows = answer["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{answer}");
    // The open tab and both saved spellings are one checkout. The two saved ones tie on time, so the folder is the
    // one written first in order (`C:/Repo/App`), on every read.
    let app = rows
        .iter()
        .find(|row| row["sessions"].as_array().unwrap().len() == 3)
        .expect("one row for the three spellings");
    assert_eq!(app["path"], "C:/Repo/App", "{answer}");
    assert_eq!(app["repo"], "App", "{answer}");
    for _ in 0..5 {
        let again = control
            .run("a", "momo_sessions", json!({ "scope": "worktrees" }), None)
            .await;
        assert_eq!(worktrees_of(&again.text)["worktrees"], answer["worktrees"]);
    }
    let root = rows
        .iter()
        .find(|row| row["sessions"].as_array().unwrap().len() == 1)
        .unwrap();
    assert_eq!(root["ageSeconds"], 60.0);
    assert_eq!(root["path"], "C:\\");
    assert_eq!(root["address"], "local:C:\\");
    // Selecting either spelling finds the one row.
    for select in ["local:c:/repo/app", "C:\\Repo\\App\\", "local:C:\\"] {
        let outcome = control
            .run(
                "a",
                "momo_sessions",
                json!({ "scope": "worktrees", "select": select }),
                None,
            )
            .await;
        assert_eq!(
            worktrees_of(&outcome.text)["total"],
            1,
            "{select}: {}",
            outcome.text
        );
    }
    control.host.port().close();
}

#[test]
fn a_path_key_is_one_folder_however_it_is_written() {
    use super::worktrees::path_key;
    assert_eq!(path_key("C:\\Repo\\App"), path_key("C:/Repo/App"));
    assert_eq!(path_key("C:\\Repo\\App\\"), path_key("c:/repo/app"));
    assert_eq!(path_key("C:\\"), "c:/");
    assert_eq!(path_key("C:/"), "c:/");
    assert_ne!(path_key("C:\\"), path_key("C:"));
    assert_eq!(path_key("/repo/app/"), "/repo/app");
    assert_eq!(path_key("/"), "/");
    // A Unix path keeps its case.
    assert_ne!(path_key("/Repo"), path_key("/repo"));
}

#[tokio::test]
async fn a_bot_workers_spawn_does_not_hold_the_bot_lock_other_homes_wait_on() {
    use crate::agentctl::journal::bots::BotRecord;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("bot");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = folder.to_str().unwrap().to_owned();
    let mut caller = tab("a", "/s/a_1.jsonl");
    caller["cwd"] = json!(folder);
    let files = Files {
        bots: Some(dir.path().join("bots.json")),
        ..Files::default()
    };
    let (control, asked) = rig_files(
        7_391,
        state_of(vec![caller], json!({})),
        Caps::default(),
        &files,
        |method, args, _| match method {
            // Main is still making the worker (a window, a worktree, a slow host): it never answers here.
            "spawn" => Err(NO_ANSWER.to_owned()),
            other => main_of(other, args),
        },
    );
    let other = dir.path().join("bea");
    std::fs::create_dir_all(&other).unwrap();
    for (id, name, folder) in [
        ("ada", "Ada", folder.clone()),
        ("bea", "Bea", other.to_str().unwrap().to_owned()),
    ] {
        control.bots().add(BotRecord {
            id: id.into(),
            name: name.into(),
            folder,
            ..BotRecord::default()
        });
    }
    let opening = {
        let control = control.clone();
        tokio::spawn(async move {
            control
                .run(
                    "a",
                    "momo_session_open",
                    json!({ "message": "Title: work\nbody", "folder": "/w" }),
                    None,
                )
                .await
        })
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while names(&asked, "spawn").is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the open never reached its spawn"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // While the spawn waits, the bot lock is free: Homes (local and a paired `homeChat`) answer at once.
    assert!(control.bot_moves.try_read().is_ok());
    let home = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        control.open_home_chat("bea"),
    )
    .await;
    assert!(home.is_ok(), "open_home_chat waited behind a bot's spawn");
    assert!(!opening.is_finished());
    opening.abort();
    control.host.port().close();
}

#[tokio::test]
async fn paired_answers_require_the_owner_to_verify_the_page_and_ignore_cached_replies() {
    for (index, mode) in ["hidden", "unknown", "legacy", "switched", "visible"]
        .into_iter()
        .enumerate()
    {
        let mut view = desk_tab("v", false);
        view["lastRun"] = json!({"stopReason":"stop", "reply":"private cache"});
        let (control, asked) = rig_with(
            82900 + index as u64,
            desk_state(vec![view]),
            move |method, args, _| match method {
                "stored" if args["device"] == "d1" => {
                    if mode == "unknown" {
                        return Ok(json!([]));
                    }
                    Ok(
                        json!([{"id":DESK_ID, "path":DESK_PATH, "title":"Report gap", "cwd":"/w", "modified":"2026-11-19", "messageCount":1, "status":"idle", "hidden":mode=="hidden"}]),
                    )
                }
                "command" if args["tabId"] != "v" => main_of(method, args),
                "command" if args["command"]["type"] == "get_last_assistant_text" => {
                    Ok(json!({"success":true,"data":{"text":"private unchecked"}}))
                }
                "command" if args["command"]["type"] == "get_transcript_page" => {
                    let mut page = json!({"success":true,"data":{"messages":[{"role":"assistant","content":"verified answer"}],"totalMessages":1,"startIndex":0}});
                    if mode != "legacy" {
                        page["forAgentsVerified"] = if mode == "switched" {
                            json!("/other")
                        } else {
                            args["command"]["forAgentsSession"].clone()
                        };
                    }
                    Ok(page)
                }
                other => main_of(other, args),
            },
        );
        let list = control.run("a", "momo_sessions", json!({}), None).await;
        let result = control
            .run("a", "momo_session_result", json!({"session":"v"}), None)
            .await;
        assert_eq!(
            result.is_error,
            mode != "visible",
            "{mode}: {}",
            result.text
        );
        for text in [&list.text, &result.text] {
            assert!(!text.contains("private"), "{mode}: {text}");
            assert_eq!(
                text.contains("verified answer"),
                mode == "visible",
                "{mode}: {text}"
            );
        }
        assert_eq!(control.mem().collected.contains("v"), mode == "visible");
        assert!(
            names(&asked, "command")
                .iter()
                .filter(|ask| ask["tabId"] == "v")
                .all(|ask| !matches!(mode, "hidden" | "unknown")
                    && (ask["command"]["forAgentsSession"] == DESK_PATH
                        || ask["command"] == json!({"type":"get_state","brief":true})))
        );
        control.host.port().close();
    }
}

#[tokio::test]
async fn a_paired_sleeping_tabs_cached_answer_is_not_in_a_hidden_list_row() {
    let mut state = asleep_on_desk("ready");
    state["tabs"][1]["lastRun"] = json!({"stopReason":"stop","reply":"cached private answer"});
    let (control, _) = rig_with(82910, state, |method, args, _| main_of(method, args));
    let list = control.run("a", "momo_sessions", json!({}), None).await;
    assert!(
        !list.text.contains("cached private answer"),
        "{}",
        list.text
    );
    let query = control
        .run("a", "momo_sessions", json!({"query":"Report gap"}), None)
        .await;
    assert!(!query.text.contains("- v "), "{}", query.text);
    control.host.port().close();
}

#[tokio::test]
async fn a_paired_sleeping_tab_needs_the_owner_even_without_a_cached_reply() {
    let (control, asked) = rig_with(
        82914,
        asleep_on_desk("ready"),
        |method, args, _| match method {
            "storedMessages" => {
                Ok(json!([{"role":"assistant","content":"unchecked saved answer"}]))
            }
            other => main_of(other, args),
        },
    );
    let result = control
        .run("a", "momo_session_result", json!({"session":"v"}), None)
        .await;
    assert!(
        result.is_error && !result.text.contains("unchecked saved answer"),
        "{}",
        result.text
    );
    assert!(names(&asked, "storedMessages").is_empty());
    assert!(!control.mem().collected.contains("v"));
    control.host.port().close();
}

#[tokio::test]
async fn a_saved_answer_hidden_while_another_result_is_pending_is_never_returned() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let hidden = AtomicBool::new(false);
    let (control, _) = rig(
        82911,
        vec![tab("a", "/a"), tab("b", "/b")],
        json!({}),
        move |method, args| match method {
            "stored" => Ok(
                json!([{"id":"saved","path":"/s/s_saved.jsonl","title":"Saved","cwd":"/w","modified":"2026-11-19","messageCount":1,"status":"idle","hidden":hidden.load(Ordering::SeqCst)}]),
            ),
            "storedMessages" => Ok(json!([{"role":"assistant","content":"previously shown"}])),
            "command" => {
                hidden.store(true, Ordering::SeqCst);
                main_of(method, args)
            }
            other => main_of(other, args),
        },
    );
    let result = control
        .run(
            "a",
            "momo_session_result",
            json!({"sessions":["saved","b"],"wait":true}),
            None,
        )
        .await;
    assert!(
        result.is_error && !result.text.contains("previously shown"),
        "{}",
        result.text
    );
    assert!(!control.mem().collected.contains("b"));
    control.host.port().close();
}

#[tokio::test]
async fn paired_answers_require_visible_rows_for_remote_summaries() {
    let mut state = desk_state(Vec::new());
    state["summaries"] = json!({"d1":[
        {"sessionPath":DESK_PATH,"status":"ready","title":"private summary"},
        {"sessionPath":"/unknown","status":"ready","title":"unlisted summary"},
        {"sessionPath":"/ok","status":"running","title":"visible summary"}
    ]});
    let (control, _) = rig_with(82912, state, |method, args, _| match method {
        "stored" if args["forAgents"] == true && args["device"] == "d1" => Ok(json!([
            {"id":DESK_ID,"path":DESK_PATH,"hidden":true},
            {"id":"ok","path":"/ok","title":"visible summary"}
        ])),
        other => main_of(other, args),
    });
    let list = control
        .run("a", "momo_sessions", json!({"scope":"app"}), None)
        .await;
    assert!(list.text.contains("visible summary"), "{}", list.text);
    assert!(
        !list.text.contains("private summary") && !list.text.contains("unlisted summary"),
        "{}",
        list.text
    );
    let here = control.run("a", "momo_sessions", json!({}), None).await;
    assert!(here.text.contains("1 more open in tabs"), "{}", here.text);
    control.host.port().close();
}

#[tokio::test]
async fn paired_answers_require_background_work_to_finish_before_collection() {
    let desk = desk_main(None, false);
    let (control, _) = rig_with(
        82915,
        desk_state(vec![desk_tab("v", false)]),
        move |method, args, port| match args["command"]["type"].as_str() {
            Some("get_state") => Ok(json!({"success":true,"data":{"isSettled":false}})),
            Some("get_transcript_page") => Ok(json!({
                "success":true,"forAgentsVerified":args["command"]["forAgentsSession"],
                "data":{"messages":[],"totalMessages":0,"startIndex":0}
            })),
            _ => desk(method, args, port),
        },
    );
    let result = control
        .run("a", "momo_session_result", json!({"session":"v"}), None)
        .await;
    assert!(
        !result.is_error && result.text.contains("background work still going"),
        "{}",
        result.text
    );
    assert!(!control.mem().collected.contains("v"));
    control.host.port().close();
}

#[tokio::test]
async fn paired_answers_require_showing_the_owner_device_without_losing_the_tab() {
    let extra = json!({"summaries":{"":[
        {"tabId":"old","sessionPath":"/w/s.jsonl","status":"ready","openFor":"Old device"},
        {"tabId":"hosted-9","sessionPath":"/w/s.jsonl","status":"ready","openFor":"Laptop"}
    ]}});
    let (control, _) = rig(
        82913,
        vec![tab("a", "/a"), tab("hosted-9", "/w/s.jsonl")],
        extra,
        |method, args| match method {
            "stored" => {
                Ok(json!([{"id":"saved","path":"/w/s.jsonl","title":"Study","tabId":"hosted-9"}]))
            }
            other => main_of(other, args),
        },
    );
    let list = control
        .run("a", "momo_sessions", json!({"scope":"stored"}), None)
        .await;
    assert!(
        list.text
            .contains("open in a tab this computer runs for Laptop: idle"),
        "{}",
        list.text
    );
    assert_eq!(
        control.mem().stored.get("saved").unwrap().tab_id.as_deref(),
        Some("hosted-9")
    );
    control.host.port().close();
}

#[tokio::test(start_paused = true)]
async fn paired_wait_retries_an_interrupted_owner_check_and_an_unlisted_first_turn() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (index, mode) in ["blip", "indexing", "hidden"].into_iter().enumerate() {
        let attempts = AtomicUsize::new(0);
        let mut view = desk_tab("v", false);
        view["lastRun"] = json!({"stopReason":"stop","reply":"private cache"});
        let (control, asked) = rig_with(
            82920 + index as u64,
            desk_state(vec![view]),
            move |method, args, _| match method {
                "stored" if args["device"] == "d1" && args["forAgents"] == true => {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        match mode {
                            "blip" => return Err("[remote_offline] interrupted".into()),
                            "indexing" => return Ok(json!([])),
                            _ => {}
                        }
                    }
                    Ok(json!([{"id":DESK_ID,"path":DESK_PATH,"hidden":mode=="hidden"}]))
                }
                "command" if args["command"]["forAgentsSession"] == DESK_PATH => Ok(json!({
                    "success":true,"forAgentsVerified":DESK_PATH,
                    "data":{"messages":[{"role":"assistant","content":"owner confirmed"}],"totalMessages":1}
                })),
                other => main_of(other, args),
            },
        );
        let result = control
            .run(
                "a",
                "momo_session_result",
                json!({
                    "session":"v", "wait":true, "timeout_seconds":10
                }),
                None,
            )
            .await;
        assert_eq!(result.is_error, mode == "hidden", "{mode}: {}", result.text);
        assert!(!result.text.contains("private cache"));
        if mode == "hidden" {
            assert!(result.text.contains("hid this session"));
            assert!(names(&asked, "command").is_empty());
        } else {
            assert!(result.text.contains("owner confirmed"), "{}", result.text);
        }
        assert_eq!(
            names(&asked, "stored").len(),
            if mode == "hidden" { 1 } else { 2 }
        );
        assert_eq!(control.mem().collected.contains("v"), mode != "hidden");
        control.host.port().close();
    }
}

#[tokio::test(start_paused = true)]
async fn paired_wait_does_not_collect_or_disclose_an_unsaved_turn_at_timeout() {
    let mut view = desk_tab("v", false);
    view["sessionPath"] = Value::Null;
    view["status"] = json!("running");
    view["busy"] = json!(true);
    view["lastRun"] = json!({"stopReason":"stop","reply":"private cache"});
    let (control, asked) = rig_with(82923, desk_state(vec![view]), |method, args, _| {
        main_of(method, args)
    });
    let result = control
        .run(
            "a",
            "momo_session_result",
            json!({"session":"v","wait":true,"timeout_seconds":1}),
            None,
        )
        .await;
    assert!(
        !result.is_error && result.text.contains("0/1 finished"),
        "{}",
        result.text
    );
    assert!(!result.text.contains("private cache") && !result.text.contains("Report gap"));
    assert!(!control.mem().collected.contains("v"));
    assert!(names(&asked, "command").is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn paired_wait_preserves_only_worker_liveness_before_indexing() {
    let mut view = desk_tab("v", false);
    view["autoClosable"] = json!(true);
    view["lastRun"] = json!({"stopReason":"stop","reply":"private cache"});
    let (control, asked) = rig_with(82924, desk_state(vec![view]), |method, args, _| {
        if method == "command" && args["command"]["type"] == "get_state" {
            return Ok(json!({"success":true,"data":{
                "isStreaming":true,"isSettled":false,"queuedMessageCount":1,
                "activeTool":{"name":"private tool","arguments":{"text":"private"}},
                "model":{"id":"private","provider":"test"}
            }}));
        }
        main_of(method, args)
    });
    let tab = control.host.state().tabs[1].clone();
    let session = control.session_state(&tab).await;
    let state = session.state.unwrap();
    assert!(state.is_streaming && state.is_settled == Some(false));
    assert_eq!(state.queued_message_count, Some(1.0));
    assert!(state.active_tool.is_none() && state.model.is_none());
    assert!(session.last.is_none() && session.step.is_none());
    let result = control
        .run("a", "momo_session_result", json!({"session":"v"}), None)
        .await;
    assert!(
        result.is_error && !result.text.contains("private"),
        "{}",
        result.text
    );
    assert!(
        names(&asked, "command")
            .iter()
            .all(|a| a["command"] == json!({"type":"get_state","brief":true}))
    );
    control.host.port().close();
}

/// Remote link and first-save notifications come from the host. They must
/// advance even while no agent is allowed to read the running tab.
#[tokio::test(start_paused = true)]
async fn paired_wait_collects_the_verified_answer_when_the_running_worker_finishes() {
    for (index, mode) in ["blip", "fresh", "listed"].into_iter().enumerate() {
        let mut view = desk_tab("v", false);
        view["busy"] = json!(true);
        view["status"] = json!("running");
        view["lastRun"] = json!({"stopReason":"stop","reply":"previous answer"});
        let start = tokio::time::Instant::now();
        let (control, _) = rig_with(
            982_901 + index as u64,
            desk_state(vec![view]),
            move |method, args, _| {
                let early = start.elapsed().as_secs() < 1;
                match method {
                    "stored" if args["device"] == "d1" && args["forAgents"] == true => {
                        match (early, mode) {
                            (true, "blip") => Err("[remote_offline] the link dropped".into()),
                            (true, "fresh") => Ok(json!([])),
                            _ => Ok(json!([{"id":DESK_ID,"path":DESK_PATH}])),
                        }
                    }
                    "command" if args["tabId"] == "v" => {
                        assert!(!early || mode == "listed", "{mode}: premature read");
                        if args["command"]["type"] == "get_state" {
                            return Ok(json!({"success":true,"data":{"isSettled":!early}}));
                        }
                        assert_eq!(args["command"]["forAgentsSession"], DESK_PATH);
                        let messages = if early {
                            json!([])
                        } else {
                            json!([{"role":"assistant","content":"the answer"}])
                        };
                        Ok(json!({"success":true,"forAgentsVerified":DESK_PATH,
                            "data":{"messages":messages,"totalMessages":u8::from(!early),"startIndex":0}}))
                    }
                    other => main_of(other, args),
                }
            },
        );
        let finish = async {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let state = desk_state(vec![desk_tab("v", false)]).to_string();
            crate::ports::apply_state(control.host.port(), 100, &state).unwrap();
        };
        let (out, ()) = tokio::join!(
            control.run(
                "a",
                "momo_session_result",
                json!({"session":"v","wait":true,"timeout_seconds":8}),
                None
            ),
            finish
        );
        assert!(
            !out.is_error && out.text.contains("the answer"),
            "{mode}: {}",
            out.text
        );
        assert!(!out.text.contains("previous answer"));
        assert!(control.mem().collected.contains("v"));
        assert!(start.elapsed().as_secs() < 8);
        control.host.port().close();
    }
}

fn disconnected_child(id: u64, link: &str) -> (AgentControl, Asked) {
    let mut child = desk_tab("v", false);
    child["status"] = json!("starting");
    child["busySince"] = json!(1_700_000_000_000u64);
    if link == "connecting" {
        child["title"] = json!("");
    }
    child["lastRun"] = json!({"stopReason":"stop","reply":"private cache"});
    let mut state = desk_state(vec![child]);
    state["devices"][0]["state"] = json!(link);
    state["parents"] = json!({"v":{"callerTabId":"a"}});
    rig_with(id, state, |method, args, _| match method {
        "stored" if args["device"] == "d1" => Err("[remote_offline] link down".into()),
        other => main_of(other, args),
    })
}

#[tokio::test(start_paused = true)]
async fn open_list_reports_a_down_link_without_waiting_or_showing_private_content() {
    for (id, link, args) in [
        (82930, "offline", json!({})),
        (82931, "connecting", json!({"device":"Desk"})),
    ] {
        let (control, asked) = disconnected_child(id, link);
        let start = tokio::time::Instant::now();
        let list = control.run("a", "momo_sessions", args, None).await;
        control.host.port().close();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "waited {:?}: {}",
            start.elapsed(),
            list.text
        );
        assert!(
            !list.is_error
                && list
                    .text
                    .contains(&format!("Desk is {link} (its link is down")),
            "{}",
            list.text
        );
        assert!(!list.text.contains("Report gap") && !list.text.contains("private cache"));
        assert!(names(&asked, "stored").is_empty());
    }
}

#[tokio::test(start_paused = true)]
async fn board_reports_a_down_link_without_waiting_or_showing_private_content() {
    let (control, asked) = disconnected_child(82932, "offline");
    let start = tokio::time::Instant::now();
    let board = control.review("a").await.unwrap();
    control.host.port().close();
    assert!(
        start.elapsed() < std::time::Duration::from_secs(1),
        "waited {:?}: {board}",
        start.elapsed()
    );
    let item = &board["items"][0];
    assert_eq!(item["tabId"], "v");
    assert_eq!(item["state"], "running");
    assert_eq!(item["runningSince"], 1_700_000_000_000u64);
    assert!(
        item["step"]
            .as_str()
            .unwrap()
            .contains("Desk is offline (its link is down"),
        "{board}"
    );
    assert!(!item.to_string().contains("Report gap"));
    assert_eq!(item["answer"], "");
    assert!(names(&asked, "stored").is_empty());
}

#[tokio::test(start_paused = true)]
async fn open_list_checks_a_dropped_link_only_once() {
    let (control, asked) = disconnected_child(82933, "online");
    let list = control.run("a", "momo_sessions", json!({}), None).await;
    control.host.port().close();
    assert!(
        !list.is_error && list.text.contains("visibility not confirmed"),
        "{}",
        list.text
    );
    assert!(!list.text.contains("Report gap") && !list.text.contains("private cache"));
    assert_eq!(names(&asked, "stored").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn open_list_checks_a_dropped_link_only_once_even_after_owner_confirmation() {
    for (id, status) in [(82934, "ready"), (82935, "asleep")] {
        let mut child = desk_tab("v", false);
        child["status"] = json!(status);
        child["lastRun"] = json!({"stopReason":"stop","reply":"private cache"});
        let state = desk_state(vec![child]);
        let (control, asked) = rig_with(id, state.clone(), move |method, args, port| {
            match method {
                "stored" if args["device"] == "d1" => {
                    return Ok(json!([{"id":DESK_ID,"path":DESK_PATH}]));
                }
                "command" if args["command"]["forAgentsSession"] == DESK_PATH => {}
                "storedMessages" if args["session"]["device"] == "d1" => {}
                other => return main_of(other, args),
            }
            let mut state = state.clone();
            state["devices"][0]["state"] = json!("connecting");
            crate::ports::apply_state(port, 40, &state.to_string()).unwrap();
            Err("[remote_offline] link down".into())
        });
        let start = tokio::time::Instant::now();
        let list = control.run("a", "momo_sessions", json!({}), None).await;
        control.host.port().close();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(1),
            "{status}: waited {:?}",
            start.elapsed()
        );
        assert!(
            !list.is_error && list.text.contains("Desk is connecting (its link is down"),
            "{}",
            list.text
        );
        assert!(!list.text.contains("Report gap") && !list.text.contains("private cache"));
        assert_eq!(names(&asked, "stored").len(), 1);
    }
}

/// Main as it is while the person answers a stop card: tab `b` goes on in another session before the answer.
fn main_switching_at_the_card(
    method: &str,
    args: &Value,
    port: &Port<HostState>,
    device: Option<&str>,
) -> Result<Value, String> {
    if method == "confirm" {
        let mut moved = tab("b", "/s/z_9.jsonl");
        if let Some(device) = device {
            moved["device"] = json!(device);
        }
        let after = state_of(vec![tab("a", "/s/x_1.jsonl"), moved], json!({}));
        crate::ports::apply_state(port, 10, &after.to_string()).unwrap();
        return Ok(json!(true));
    }
    if method == "deleteSession" {
        return Ok(Value::Null);
    }
    main_of(method, args)
}

/// F8: the person approved a stop of the session the tab held when it was asked. When the tab went on in another
/// session while the card waited, neither that one nor the old one is stopped, closed, deleted or recorded.
#[tokio::test]
async fn a_stop_approved_for_one_session_never_reaches_the_one_that_took_its_tab() {
    for (id, device, args) in [
        (73_201, None, json!({ "session": "b", "delete": true })),
        (
            73_202,
            None,
            json!({ "session": "b", "close": true, "delete": true }),
        ),
        (73_203, None, json!({ "session": "b", "close": true })),
        (73_204, None, json!({ "session": "b" })),
        (
            73_205,
            Some("peer"),
            json!({ "session": "b", "delete": true }),
        ),
    ] {
        let mut busy = tab("b", "/s/y_2.jsonl");
        busy["busy"] = json!(true);
        if let Some(device) = device {
            busy["device"] = json!(device);
        }
        let (control, asked) = rig_with(
            id,
            state_of(vec![tab("a", "/s/x_1.jsonl"), busy], json!({})),
            move |method, args, port| main_switching_at_the_card(method, args, port, device),
        );
        let outcome = control
            .run("a", "momo_session_stop", args.clone(), None)
            .await;
        assert_eq!(names(&asked, "confirm").len(), 1, "{args}");
        assert!(outcome.is_error, "{args}: {}", outcome.text);
        assert!(
            outcome.text.contains("another session"),
            "{args}: {}",
            outcome.text
        );
        for method in ["deleteSession", "release", "view", "mail"] {
            assert!(names(&asked, method).is_empty(), "{args}: {method}");
        }
        assert!(
            !names(&asked, "command")
                .iter()
                .any(|sent| sent["command"]["type"] == "abort"),
            "{args}"
        );
        assert!(control.fates().find("b").is_none(), "{args}");
        assert!(control.fates().find("y").is_none(), "{args}");
        assert!(!control.mem().closing.contains("b"), "{args}");
        control.host.port().close();
    }
}

/// F8: every step names the session it was approved for, so main can refuse one that reaches a switched tab. Main's
/// refusal records no deletion.
#[tokio::test]
async fn a_delete_names_its_session_to_main_and_a_refusal_records_nothing() {
    let (control, asked) = rig(
        73_206,
        vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_cccc3333.jsonl")],
        json!({ "parents": { "c1": { "callerTabId": "a" } } }),
        |method, args| match method {
            "deleteSession" if args["expected"]["sessionPath"] == "/s/c_cccc3333.jsonl" => {
                Err("[target_changed] The tab went on in another session.".into())
            }
            "deleteSession" => Ok(Value::Null),
            other => main_of(other, args),
        },
    );
    let outcome = control
        .run(
            "a",
            "momo_session_stop",
            json!({ "session": "c1", "delete": true }),
            None,
        )
        .await;
    assert!(outcome.is_error, "{}", outcome.text);
    assert_eq!(names(&asked, "deleteSession").len(), 1);
    assert!(control.fates().find("c1").is_none());
    assert!(names(&asked, "mail").is_empty());
    control.host.port().close();
}

/// F21: a close under way keeps its mark while another stop of the same tab comes and goes.
#[tokio::test(start_paused = true)]
async fn a_second_stop_never_clears_the_mark_of_a_close_under_way() {
    for (id, args) in [
        (73_207, json!({ "session": "c1", "close": true })),
        (73_208, json!({ "session": "c1", "delete": true })),
        (73_209, json!({ "session": "c1" })),
    ] {
        let (control, asked) = rig(
            id,
            vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_cccc3333.jsonl")],
            json!({ "parents": { "c1": { "callerTabId": "a" } } }),
            |method, args| match method {
                "deleteSession" => Ok(Value::Null),
                other => main_of(other, args),
            },
        );
        assert!(control.begin_closing("c1"));
        let outcome = control
            .run("a", "momo_session_stop", args.clone(), None)
            .await;
        assert!(outcome.is_error, "{args}: {}", outcome.text);
        assert!(outcome.text.contains("already"), "{args}: {}", outcome.text);
        assert!(
            control.mem().closing.contains("c1"),
            "{args}: the first close still holds its mark"
        );
        assert!(names(&asked, "deleteSession").is_empty(), "{args}");
        assert!(names(&asked, "view").is_empty(), "{args}");
        control.host.port().close();
    }
}

/// F21: a stop that is dropped midway (its call was cancelled) leaves no mark that would keep the tab closing for good.
#[tokio::test]
async fn a_cancelled_stop_takes_its_closing_mark_along() {
    let (control, asked) = rig(
        73_210,
        vec![tab("a", "/s/x_1.jsonl"), tab("c1", "/s/c_cccc3333.jsonl")],
        json!({ "parents": { "c1": { "callerTabId": "a" } } }),
        |method, args| match method {
            "deleteSession" => Err(NO_ANSWER.into()),
            other => main_of(other, args),
        },
    );
    {
        let stop = control.run(
            "a",
            "momo_session_stop",
            json!({ "session": "c1", "delete": true }),
            None,
        );
        tokio::pin!(stop);
        let asked = asked.clone();
        let reached = async move {
            while names(&asked, "deleteSession").is_empty() {
                tokio::task::yield_now().await;
            }
        };
        tokio::select! {
            outcome = &mut stop => panic!("main never answered: {}", outcome.text),
            () = reached => {}
        }
        assert!(control.mem().closing.contains("c1"));
    }
    assert!(!control.mem().closing.contains("c1"));
    control.host.port().close();
}

/// F21: a close nobody asked for keeps to its own mark. Dropped midway it leaves none, and one that ends late never
/// takes the mark of a later close of the same tab.
#[tokio::test]
async fn an_automatic_close_takes_only_its_own_closing_mark_along() {
    for (id, dropped) in [(73_211, true), (73_212, false)] {
        let mut child = tab("c1", "/s/c_cccc3333.jsonl");
        child["autoClosable"] = json!(true);
        child["webEdits"] = json!("unreported");
        child["lastRun"] = json!({ "id": 1, "stopReason": "stop" });
        child["closeTurn"] = json!({ "pool": 1, "entry": 1, "turn": 1 });
        let later = Arc::new(std::sync::OnceLock::<AgentControl>::new());
        let other = later.clone();
        let (control, asked) = rig(
            id,
            vec![tab("a", "/s/x_1.jsonl"), child],
            json!({ "parents": { "c1": { "callerTabId": "a" } } }),
            move |method, args| match method {
                "release" if dropped => Err(NO_ANSWER.into()),
                // The tab was released and is closed again by someone else before this close hears its answer.
                "release" => {
                    let control = other.get().unwrap();
                    assert!(control.mem().closing.remove("c1"));
                    assert!(control.begin_closing("c1"));
                    Ok(json!(false))
                }
                method => main_of(method, args),
            },
        );
        assert!(later.set(control.clone()).is_ok());
        {
            let close = control.close_orphans(vec!["c1".into()], None);
            tokio::pin!(close);
            if dropped {
                let reached = async {
                    while names(&asked, "release").is_empty() {
                        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                    }
                };
                tokio::select! {
                    () = &mut close => panic!("the close was never answered"),
                    () = reached => {}
                }
                assert!(control.mem().closing.contains("c1"));
            } else {
                close.await;
            }
        }
        assert_eq!(names(&asked, "release").len(), 1);
        assert_eq!(control.mem().closing.contains("c1"), !dropped);
        control.host.port().close();
    }
}

/// F21: the background session of an app action is marked while it is up. An action that is dropped midway (its call
/// was cancelled) closes it all the same, and neither its mark nor its count stays.
#[tokio::test]
async fn a_cancelled_app_command_closes_its_background_session_and_leaves_no_mark() {
    for (id, status) in [(73_213, "ready"), (73_214, "starting")] {
        let mut utility = tab("util0001", "/s/u_uuuu4444.jsonl");
        utility["device"] = json!("dev-studio");
        utility["hidden"] = json!(true);
        utility["status"] = json!(status);
        let (control, asked) = rig(
            id,
            vec![tab("a", "/s/x_1.jsonl"), utility],
            json!({ "devices": [{ "id": "dev-studio", "name": "Studio", "state": "online" }] }),
            |method, args| match method {
                "spawn" => Ok(json!({ "tabId": "util0001" })),
                "command" => Err(NO_ANSWER.into()),
                "deleteSession" => Ok(Value::Null),
                other => main_of(other, args),
            },
        );
        {
            let command = json!({ "type": "get_state" });
            let call = control.rpc_on("a", "Studio", &command);
            tokio::pin!(call);
            let reached = async {
                while !control.mem().closing.contains("util0001")
                    || status == "ready" && names(&asked, "command").is_empty()
                {
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            };
            tokio::select! {
                _ = &mut call => panic!("{status}: main never answered"),
                () = reached => {}
            }
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while names(&asked, "deleteSession").is_empty() || !control.mem().closing.is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{status}: the background session stayed"));
        assert!(control.mem().utility_tabs.is_empty(), "{status}");
        assert!(control.mem().app_runs.is_empty(), "{status}");
        control.host.port().close();
    }
}

/// The last action of a caller takes the background sessions along in the step that says it was the last: an action
/// that starts right after it opens its own, and never works in one about to be deleted.
#[tokio::test]
async fn an_app_command_right_after_a_cancelled_one_opens_its_own_background_session() {
    let utility = |id: &str| {
        let mut utility = tab(id, &format!("/s/{id}.jsonl"));
        utility["device"] = json!("dev-studio");
        utility["hidden"] = json!(true);
        utility
    };
    let (spawned, sent) = (Mutex::new(0), Mutex::new(0));
    let next = |count: &Mutex<i32>| {
        let mut count = count.lock().unwrap();
        *count += 1;
        *count
    };
    let (control, asked) = rig(
        73_215,
        vec![
            tab("a", "/s/x_1.jsonl"),
            utility("util0001"),
            utility("util0002"),
        ],
        json!({ "devices": [{ "id": "dev-studio", "name": "Studio", "state": "online" }] }),
        move |method, args| match method {
            "spawn" => Ok(json!({ "tabId": format!("util000{}", next(&spawned)) })),
            "command" if next(&sent) == 1 => Err(NO_ANSWER.into()),
            "command" => Ok(json!({ "success": true, "data": { "by": args["tabId"] } })),
            "deleteSession" => Ok(Value::Null),
            other => main_of(other, args),
        },
    );
    let command = json!({ "type": "get_state" });
    {
        let call = control.rpc_on("a", "Studio", &command);
        tokio::pin!(call);
        let reached = async {
            while names(&asked, "command").is_empty() {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        };
        tokio::select! {
            _ = &mut call => panic!("main never answered"),
            () = reached => {}
        }
    }
    let answer = control.rpc_on("a", "Studio", &command).await.unwrap();
    assert_eq!(answer.data, Some(json!({ "by": "util0002" })));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while names(&asked, "deleteSession").len() < 2 || !control.mem().closing.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("both background sessions are closed");
    let mut closed: Vec<_> = names(&asked, "deleteSession")
        .iter()
        .map(|args| args["tabId"].clone())
        .collect();
    closed.sort_by_key(Value::to_string);
    assert_eq!(closed, ["util0001", "util0002"]);
    assert!(control.mem().utility_tabs.is_empty());
    assert!(control.mem().app_runs.is_empty());
    control.host.port().close();
}

#[tokio::test]
async fn home_learning_new_worker_inherits_a_private_openers_veto() {
    use crate::agentctl::service::home_repo::tests::Fixture;
    let fixture = Fixture::new().await;
    // Home requires an absolute cwd. The fake host's default "/w" has no drive on Windows.
    let workspace = tempfile::tempdir().unwrap();
    let folder = workspace.path();
    let mut parent = tab("a", "provider-thread");
    parent["cwd"] = json!(folder);
    parent["backend"] = json!({"kind":"provider_cli","provider":"codex"});
    parent["laneTab"] = json!("parent-lane");
    let mut worker = tab("c1", folder.join("child.jsonl").to_str().unwrap());
    worker["cwd"] = json!(folder);
    worker["laneTab"] = json!("child-lane");
    let (control, _) = rig(
        87_417,
        vec![parent, worker],
        json!({"windowOf":{"a":"1","c1":"1"}}),
        |method, args| match method {
            "spawn" => Ok(json!({"tabId":"c1"})),
            other => main_of(other, args),
        },
    );
    control
        .connect_home_repo(fixture.home.clone(), None)
        .unwrap();
    control.set_home_window(|win, _| Some(win.to_string()));
    let state = control.host.state();
    let parent = control.home_turn(&state.tabs[0]).unwrap();
    let child = control.home_turn(&state.tabs[1]).unwrap();
    parent.session_private(Some(true)).unwrap();
    let result = control
        .run(
            "a",
            "momo_session_open",
            json!({"message":"Investigate","folder":folder}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    parent.session_private(Some(false)).unwrap();
    assert!(child.session_private(None).unwrap());
    child.session_private(Some(false)).unwrap();
    assert!(!child.session_private(None).unwrap());
    control.host.port().close();
}
