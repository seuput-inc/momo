//! `remote-sidecar.test.ts`' cases on the core's remote tab: the same fake link (records each request, answers from
//! per-method handlers, refuses while not online) and the same expectations, case for case. The picture, transcript
//! and sign-in stand-in cases stay in the TypeScript suite until their cutover (module docs).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::sync::oneshot;

use super::*;

type Handler = Arc<dyn Fn(&Value) -> BoxFuture<'static, Result<Value, LinkError>> + Send + Sync>;

#[derive(Clone, Debug)]
struct Sent {
    method: String,
    params: Value,
    timeout_ms: Option<u64>,
}

struct FakeLink {
    state: Mutex<LinkState>,
    sent: Mutex<Vec<Sent>>,
    attached: AtomicBool,
    handlers: Mutex<HashMap<String, Handler>>,
}

fn answer(value: Value) -> Handler {
    Arc::new(move |_| {
        let value = value.clone();
        Box::pin(async move { Ok(value) })
    })
}

fn fail(code: &str, message: &str) -> Handler {
    let error = LinkError::new(code, message);
    Arc::new(move |_| {
        let error = error.clone();
        Box::pin(async move { Err(error) })
    })
}

/// A host refusal as `codedError` words it: `[code] message`.
fn coded(code: &str, message: &str) -> Handler {
    fail("error", &format!("[{code}] {message}"))
}

impl FakeLink {
    fn new() -> Arc<FakeLink> {
        Arc::new(FakeLink {
            state: Mutex::new(LinkState::Online),
            sent: Mutex::new(Vec::new()),
            attached: AtomicBool::new(false),
            handlers: Mutex::new(HashMap::new()),
        })
    }

    fn set_state(&self, state: LinkState) {
        *self.state.lock().unwrap() = state;
    }

    fn attach(&self, attached: bool) {
        self.attached.store(attached, Ordering::SeqCst);
    }

    fn handle(&self, method: &str, handler: Handler) {
        self.handlers.lock().unwrap().insert(method.into(), handler);
    }

    fn unhandle(&self, method: &str) {
        self.handlers.lock().unwrap().remove(method);
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    /// The requests sent, without the `tab.shown` notice every open is followed by.
    fn methods(&self) -> Vec<String> {
        self.sent()
            .into_iter()
            .filter(|s| s.method != "tab.shown")
            .map(|s| s.method)
            .collect()
    }
}

impl TabLink for FakeLink {
    fn device(&self) -> String {
        "host-b".into()
    }

    fn state(&self) -> LinkState {
        *self.state.lock().unwrap()
    }

    fn request(
        &self,
        method: &str,
        params: Value,
        timeout_ms: Option<u64>,
    ) -> BoxFuture<'static, Result<Value, LinkError>> {
        if self.state() != LinkState::Online {
            return Box::pin(async { Err(LinkError::new("remote_offline", "host-b is offline")) });
        }
        self.sent.lock().unwrap().push(Sent {
            method: method.into(),
            params: params.clone(),
            timeout_ms,
        });
        let handler = self.handlers.lock().unwrap().get(method).cloned();
        let attached = self.attached.load(Ordering::SeqCst);
        let method = method.to_owned();
        Box::pin(async move {
            if let Some(handler) = handler {
                return handler(&params).await;
            }
            Ok(match method.as_str() {
                "tab.open" => json!({
                    "cwd": format!("/canonical{}", params["cwd"].as_str().unwrap_or_default()),
                    "kind": "agent",
                    "attached": attached,
                }),
                "tab.command" => {
                    json!({"type": "response", "command": "get_state", "success": true, "data": {"ok": 1}})
                }
                _ => Value::Null,
            })
        })
    }
}

#[derive(Default)]
struct Recorder {
    outs: Mutex<Vec<Out>>,
}

impl Sink for Recorder {
    fn emit(&self, out: Out) {
        self.outs.lock().unwrap().push(out);
    }
}

impl Recorder {
    fn outs(&self) -> Vec<Out> {
        self.outs.lock().unwrap().clone()
    }

    fn statuses(&self) -> Vec<Value> {
        self.outs()
            .into_iter()
            .filter_map(|o| match o {
                Out::Status { payload, .. } => Some(payload),
                _ => None,
            })
            .collect()
    }

    fn status_names(&self) -> Vec<String> {
        self.statuses()
            .iter()
            .map(|s| s["status"].as_str().unwrap().to_owned())
            .collect()
    }

    fn events(&self, name: &str) -> Vec<Value> {
        self.outs()
            .into_iter()
            .filter_map(|o| match o {
                Out::Event { name: n, arg } if n == name => Some(arg),
                _ => None,
            })
            .collect()
    }

    fn deferred(&self) -> Vec<String> {
        self.outs()
            .into_iter()
            .filter_map(|o| match o {
                Out::DeferClose(rtab) => Some(rtab),
                _ => None,
            })
            .collect()
    }

    fn disposed(&self) -> usize {
        self.outs()
            .iter()
            .filter(|o| matches!(o, Out::Disposed))
            .count()
    }

    fn steps(&self) -> Vec<String> {
        self.outs()
            .into_iter()
            .filter_map(|o| match o {
                Out::Log { step, details } => {
                    Some(match details.get("step").and_then(Value::as_str) {
                        Some(s) => format!("{step} {s}"),
                        None => step.into(),
                    })
                }
                _ => None,
            })
            .collect()
    }

    fn failed_open(&self) -> Value {
        self.outs()
            .into_iter()
            .find_map(|out| match out {
                Out::Log {
                    step: "failed",
                    mut details,
                } => {
                    assert!(details.remove("ms").is_some_and(|v| v.is_u64()));
                    Some(Value::Object(details))
                }
                _ => None,
            })
            .expect("failed open diagnostic")
    }

    fn clear(&self) {
        self.outs.lock().unwrap().clear();
    }
}

struct Rig {
    link: Arc<FakeLink>,
    tab: Arc<RemoteTab>,
    out: Arc<Recorder>,
}

fn options() -> TabOptions {
    let known: HashSet<String> = [
        "remote_offline",
        "remote_timeout",
        "session_deleted",
        "view_ended",
        "session_open_in_tab",
        "session_folder_missing",
        "sidecar_not_connected",
        "invalid_params",
        "unsupported",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    TabOptions {
        rtab: "tab-1".into(),
        cwd: "/p".into(),
        kind: "agent".into(),
        fresh: true,
        agent_opened: false,
        worker_route: None,
        backend: None,
        resume_handle: None,
        session_title: None,
        lists_ref: None,
        offline_message: Arc::new(|| "Device offline".into()),
        unanswered_message: Arc::new(|| "Host B has not answered yet".into()),
        keep_on_host: Arc::new(|| false),
        max_command_timeout_ms: 600_000,
        known_codes: Arc::new(known),
        bytes: None,
        sign_in: None,
    }
}

fn rig_with(options: TabOptions) -> Rig {
    let link = FakeLink::new();
    let out = Arc::new(Recorder::default());
    let tab = RemoteTab::new(options, link.clone(), out.clone());
    Rig { link, tab, out }
}

fn rig() -> Rig {
    rig_with(options())
}

async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

fn host_status(status: &str, extra: Value) -> Value {
    let mut arg = json!({
        "status": status,
        "statusPayload": {},
        "processAlive": status == "ready",
        "cwd": "/canonical/p",
        "kind": "agent",
    });
    for (key, value) in extra.as_object().unwrap() {
        arg[key] = value.clone();
    }
    arg
}

fn status(tab: &Arc<RemoteTab>, status: &str, extra: Value) {
    tab.handle_event("status", Some(&host_status(status, extra)));
}

async fn drop_and_return(rig: &Rig, attached: bool) {
    rig.link.set_state(LinkState::Offline);
    rig.tab.link_state_changed(LinkState::Offline);
    rig.link.set_state(LinkState::Online);
    rig.link.attach(attached);
    rig.tab.link_state_changed(LinkState::Online);
    settle().await;
}

#[tokio::test]
async fn paired_worker_scratch_is_requested_before_start_even_for_throwaway_workers() {
    for route in [
        Some(json!({"role":"worker","slot":0})),
        Some(json!({"role":"worker","slot":1,"nature":"light"})),
        None, // Explicit model.
    ] {
        let mut opts = options();
        opts.agent_opened = true;
        opts.worker_route = route.clone();
        let r = rig_with(opts);
        r.tab.start();
        settle().await;
        assert_eq!(r.link.methods(), ["tab.open", "tab.start"]);
        let open = &r.link.sent()[0].params;
        assert_eq!(open.get("workerRoute"), route.as_ref());
        assert_eq!(open["workerScratch"], true);
        r.tab.lock().resume = Some("saved-thread".into());
        let resumed = r.tab.open_params(&r.tab.lock());
        assert!(resumed.get("workerScratch").is_none());
        assert!(resumed.get("workerRoute").is_none());
        r.tab.dispose();
    }
}

#[tokio::test]
async fn opens_and_starts_the_tab_on_the_host_then_re_emits_the_hosts_events() {
    let r = rig();
    assert_eq!(r.tab.status(), "asleep");
    assert!(!r.tab.takes_commands());
    assert_eq!(r.tab.device(), "host-b");
    r.tab.start();
    assert_eq!(r.tab.status(), "starting");
    settle().await;
    assert_eq!(r.link.methods(), ["tab.open", "tab.start"]);
    assert_eq!(
        r.link.sent()[0].params,
        json!({"rtab": "tab-1", "cwd": "/p", "kind": "agent", "fresh": true})
    );
    // The host's canonical cwd wins.
    assert_eq!(r.tab.cwd(), "/canonical/p");

    status(
        &r.tab,
        "ready",
        json!({"statusPayload": {"modelFallback": "x/y", "junk": 1}}),
    );
    assert_eq!(r.tab.status(), "ready");
    assert!(r.tab.process_alive());
    assert_eq!(
        r.out.statuses().last().unwrap(),
        &json!({"status": "ready", "cwd": "/canonical/p", "modelFallback": "x/y"})
    );

    r.out.clear();
    let batch = json!([{"type": "agent_start"}]);
    r.tab.handle_event("events", Some(&batch));
    r.tab.handle_event(
        "extensionUi",
        Some(&json!({"id": "ui-1", "method": "confirm"})),
    );
    r.tab.handle_event(
        "hostToolCall",
        Some(&json!({"id": "ht-1", "toolName": "momo_report"})),
    );
    assert_eq!(
        r.out.outs(),
        vec![
            Out::Events {
                public: vec![json!({"type": "agent_start"})],
                host: vec![json!({"type": "agent_start"})],
            },
            Out::Event {
                name: "extensionUi".into(),
                arg: json!({"id": "ui-1", "method": "confirm"})
            },
            Out::Event {
                name: "hostToolCall".into(),
                arg: json!({"id": "ht-1", "toolName": "momo_report"})
            },
        ]
    );
    let wait = json!({"requestId": "row", "step": "prepare", "wait": {"reason": "slots"}});
    r.tab.handle_event("worktreeWait", Some(&wait));
    let mut raw = wait.clone();
    raw["wait"] = json!("raw stderr");
    r.tab.handle_event("worktreeWait", Some(&raw));
    assert_eq!(r.out.events("worktreeWait"), vec![wait]);

    let bridge =
        json!({"connected": true, "ompVersion": "19.0.0", "unavailable": [{"feature": "mcp"}]});
    r.tab.handle_event("bridge", Some(&bridge));
    assert_eq!(r.out.events("bridge"), vec![bridge]);
}

#[tokio::test]
async fn a_paired_codex_worker_relays_only_the_hosts_approval_and_its_reason() {
    let mut opts = options();
    opts.agent_opened = true;
    opts.backend = Some(json!({"kind":"provider_cli","provider":"codex"}));
    let r = rig_with(opts);
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    let open = &r.link.sent()[0].params;
    assert_eq!(open["workerScratch"], true);
    assert!(open.get("approvalMode").is_none());
    assert!(r.out.events("extensionUi").is_empty());

    let card = json!({
        "type":"extension_ui_request", "id":"worker:approval:1", "method":"select",
        "title":"Allow tool: command\nprintf fixture\nProject rule",
        "codexApprovalReason":"Project rule", "options":["Approve","Deny"]
    });
    r.tab.handle_event("extensionUi", Some(&card));
    assert_eq!(r.out.events("extensionUi"), vec![card.clone()]);
    r.tab.handle_event("openAsks", Some(&json!([card])));
    assert_eq!(r.out.events("openAsks"), vec![json!([card])]);
    let deny = json!({"type":"extension_ui_response","id":card["id"],"value":"Deny"});
    r.tab.command(deny.clone(), None).await.unwrap();
    assert_eq!(r.link.methods(), ["tab.open", "tab.start", "tab.command"]);
    assert_eq!(r.link.sent().last().unwrap().params["command"], deny);
    r.tab.dispose();
}

#[tokio::test]
async fn review_support_follows_the_current_host_status() {
    let mut opts = options();
    opts.backend = Some(json!({"kind":"provider_cli","provider":"codex"}));
    let r = rig_with(opts);
    r.tab.start();
    settle().await;
    let roles = json!({"type":"get_model_roles","id":"read-1"});
    let review = json!({"type":"agent_control_review","live":true});
    let before = r.link.methods();
    let result = r.tab.command(roles.clone(), None).await.unwrap();
    assert_eq!(result["data"], json!({"roles":[]}));
    assert_eq!(result["id"], "read-1");
    r.tab.command(review.clone(), None).await.unwrap();
    assert_eq!(r.link.methods(), before);
    status(
        &r.tab,
        "ready",
        json!({"statusPayload":{"agentControlReview":true}}),
    );
    assert_eq!(r.tab.status_payload()["agentControlReview"], true);
    r.tab.command(roles, None).await.unwrap();
    r.tab.command(review.clone(), None).await.unwrap();
    assert_eq!(&r.link.methods()[before.len()..], &["tab.command"]);
    assert_eq!(r.link.sent().last().unwrap().params["command"], review);
    status(&r.tab, "ready", json!({}));
    assert!(r.tab.status_payload().get("agentControlReview").is_none());
    r.tab
        .command(json!({"type":"agent_control_review"}), None)
        .await
        .unwrap();
    assert_eq!(r.link.methods().len(), before.len() + 1);
}

#[tokio::test]
async fn shows_the_hosts_queued_start_then_its_start_and_ready() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(
        &r.tab,
        "starting",
        json!({"statusPayload": {"queued": true}}),
    );
    assert_eq!(
        r.tab.status_payload(),
        json!({"status": "starting", "cwd": "/canonical/p", "queued": true})
    );
    status(&r.tab, "starting", json!({}));
    status(&r.tab, "ready", json!({}));
    assert_eq!(r.tab.status(), "ready");
    assert_eq!(r.out.steps(), ["open", "start", "ready ready"]);
}

#[tokio::test]
async fn shows_a_hosts_slow_omp_with_what_it_printed_never_an_error() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(
        &r.tab,
        "starting",
        json!({"statusPayload": {"slow": true, "message": "loading models"}}),
    );
    assert_eq!(
        r.tab.status_payload(),
        json!({"status": "starting", "cwd": "/canonical/p", "slow": true, "message": "loading models"})
    );
    status(&r.tab, "ready", json!({}));
    assert_eq!(r.out.steps(), ["open", "start", "ready ready"]);
}

#[tokio::test]
async fn keeps_waiting_for_a_host_that_leaves_its_open_unanswered_and_opens_again() {
    let r = rig();
    let link = r.link.clone();
    r.link.handle(
        "tab.open",
        Arc::new(move |_| {
            link.unhandle("tab.open");
            Box::pin(async {
                Err(LinkError::new(
                    "timeout",
                    "tab.open timed out after 30000 ms",
                ))
            })
        }),
    );
    r.tab.start();
    settle().await;
    let slow = r
        .out
        .statuses()
        .into_iter()
        .find(|s| s.get("slow").is_some())
        .unwrap();
    assert_eq!(slow["message"], "Host B has not answered yet");
    assert_eq!(slow["status"], "starting");
    assert_eq!(r.link.methods(), ["tab.open", "tab.open", "tab.start"]);
    status(&r.tab, "ready", json!({}));
    assert_eq!(r.tab.status(), "ready");
    assert!(r.out.steps().contains(&"unanswered open".to_owned()));
    assert!(!r.out.status_names().contains(&"error".to_owned()));
}

#[tokio::test]
async fn waits_on_a_link_that_never_finishes_connecting_then_opens_once_it_is_up() {
    let r = rig();
    r.link.set_state(LinkState::Connecting);
    r.tab.start();
    settle().await;
    assert_eq!(r.tab.status(), "starting");
    assert!(r.link.methods().is_empty());
    r.link.set_state(LinkState::Online);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    assert_eq!(r.link.methods(), ["tab.open", "tab.start"]);
}

#[tokio::test]
async fn rebuilds_a_delta_read_and_asks_again_whole_for_one_it_holds_no_copy_of() {
    use crate::remote::events::delta::ReadEncoder;
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    let state =
        |count: usize| json!({"commands": (0..count).map(|n| json!({"n": n})).collect::<Vec<_>>()});
    let host = Arc::new(Mutex::new((
        ReadEncoder::new("epoch".into(), true, true),
        3usize,
    )));
    // The host's encoder answered once for a connection this tab never read: its next answer is a delta of a copy
    // the tab lacks.
    host.lock().unwrap().0.encode(Some(&state(2)), false);
    let encoder = host.clone();
    r.link.handle(
        "tab.command",
        Arc::new(move |params| {
            let fresh = params.get("fresh") == Some(&Value::Bool(true));
            let mut held = encoder.lock().unwrap();
            let count = held.1;
            held.1 += 1;
            let data = held.0.encode(Some(&state(count)), fresh);
            Box::pin(async move { Ok(json!({"type": "response", "command": "get_available_commands", "success": true, "data": data})) })
        }),
    );
    let answer = r
        .tab
        .command(json!({"type": "get_available_commands"}), None)
        .await
        .unwrap();
    assert_eq!(answer["data"], state(4));
    let fresh: Vec<Value> = r
        .link
        .sent()
        .into_iter()
        .filter(|s| s.method == "tab.command")
        .map(|s| s.params.get("fresh").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(fresh, vec![Value::Null, json!(true)]);
    let answer = r
        .tab
        .command(json!({"type": "get_available_commands"}), None)
        .await
        .unwrap();
    assert_eq!(answer["data"], state(5));
    assert_eq!(
        r.link
            .sent()
            .into_iter()
            .filter(|s| s.method == "tab.command")
            .count(),
        3
    );
}

#[tokio::test]
async fn forwards_commands_side_channel_frames_and_lifecycle_calls_to_its_rtab() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    let response = r
        .tab
        .command(json!({"type": "get_state"}), Some(20_000.0))
        .await
        .unwrap();
    assert_eq!(response["data"], json!({"ok": 1}));
    let command = r
        .link
        .sent()
        .into_iter()
        .find(|s| s.method == "tab.command")
        .unwrap();
    assert_eq!(
        command.params,
        json!({"rtab": "tab-1", "command": {"type": "get_state"}, "timeoutMs": 20_000})
    );
    // The link waits for the host's own timeout plus the round trip.
    assert!(command.timeout_ms.unwrap() > 20_000);

    let SideChannel::Sending(sent) = r
        .tab
        .send_side_channel(json!({"type": "host_tool_result", "id": "ht-1"}))
        .unwrap()
    else {
        panic!("expected a send");
    };
    sent.await.unwrap();
    assert_eq!(r.out.events("hostReplyDelivered"), vec![json!("ht-1")]);
    r.tab.sync_image_generation();
    assert!(!r.tab.adopt_cwd("/canonical/p"));
    assert!(r.tab.adopt_cwd("/elsewhere"));
    r.tab.restart(None, Some("/s/next.jsonl".into()));
    settle().await;
    let last: Vec<(String, Value)> = r
        .link
        .sent()
        .into_iter()
        .rev()
        .take(4)
        .rev()
        .map(|s| (s.method, s.params))
        .collect();
    assert_eq!(
        last,
        vec![
            (
                "tab.sideChannel".into(),
                json!({"rtab": "tab-1", "frame": {"type": "host_tool_result", "id": "ht-1"}})
            ),
            ("tab.syncImageGeneration".into(), json!({"rtab": "tab-1"})),
            (
                "tab.adoptCwd".into(),
                json!({"rtab": "tab-1", "cwd": "/elsewhere"})
            ),
            (
                "tab.restart".into(),
                json!({"rtab": "tab-1", "sessionPath": "/s/next.jsonl"})
            ),
        ]
    );
}

#[tokio::test]
async fn a_group_worker_carries_only_the_suppression_bit_and_releases_it_live() {
    let r = rig();
    r.tab.set_group_worker(true);
    r.tab.start();
    settle().await;
    let sent = r.link.sent();
    let open = sent.iter().find(|s| s.method == "tab.open").unwrap();
    assert_eq!(open.params["groupWorker"], true);
    r.tab.set_group_worker(false);
    settle().await;
    assert_eq!(
        r.link.sent().last().unwrap().params,
        json!({"rtab":"tab-1","shown":false,"groupWorker":false})
    );
}

#[tokio::test]
async fn tells_the_host_whether_a_window_here_shows_the_tab() {
    let r = rig();
    // Before the open nothing goes: the open itself is followed by the current answer.
    r.tab.set_shown(true);
    r.tab.start();
    settle().await;
    r.tab.set_shown(true);
    r.tab.set_shown(false);
    settle().await;
    let shown: Vec<Value> = r
        .link
        .sent()
        .into_iter()
        .filter(|s| s.method == "tab.shown")
        .map(|s| s.params)
        .collect();
    assert_eq!(
        shown,
        vec![
            json!({"rtab": "tab-1", "shown": true, "groupWorker": false}),
            json!({"rtab": "tab-1", "shown": false})
        ]
    );
}

#[tokio::test]
async fn marks_the_statuses_it_derives_from_the_link() {
    let r = rig();
    let seen = Arc::new(Mutex::new(Vec::new()));
    r.tab.start();
    settle().await;
    let mark = |r: &Rig, seen: &Arc<Mutex<Vec<(String, bool)>>>| {
        seen.lock()
            .unwrap()
            .push((r.tab.status(), r.tab.status_from_link()));
    };
    mark(&r, &seen);
    status(&r.tab, "ready", json!({}));
    mark(&r, &seen);
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    mark(&r, &seen);
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    mark(&r, &seen);
    status(&r.tab, "ready", json!({}));
    mark(&r, &seen);
    status(&r.tab, "restarting", json!({}));
    mark(&r, &seen);
    let expected: Vec<(String, bool)> = [
        ("starting", true),
        ("ready", false),
        ("starting", true),
        ("starting", true),
        ("ready", false),
        ("restarting", false),
    ]
    .into_iter()
    .map(|(s, b)| (s.to_owned(), b))
    .collect();
    assert_eq!(*seen.lock().unwrap(), expected);
}

#[tokio::test]
async fn hands_the_pool_the_hosts_reading_of_the_turn_and_drops_a_malformed_one() {
    let r = rig();
    r.tab.handle_event(
        "run",
        Some(&json!({"running": true, "turn": false, "elapsedMs": 1200, "extra": 1})),
    );
    r.tab.handle_event("run", Some(&json!({"running": "yes"})));
    let saga = json!({"attempt": 1, "maxAttempts": 3, "delayMs": 2000, "errorMessage": "socket closed", "elapsedMs": 900, "ended": false});
    r.tab.handle_event(
        "run",
        Some(&json!({"running": true, "turn": true, "elapsedMs": 5000, "saga": saga})),
    );
    assert_eq!(
        r.out.events("hostRun"),
        vec![
            json!({"running": true, "turn": false, "elapsedMs": 1200}),
            json!({"running": true, "turn": true, "elapsedMs": 5000, "saga": saga}),
        ]
    );
}

#[tokio::test]
async fn keeps_each_terminal_events_stamp_through_the_link_decoder() {
    let r = rig();
    let message = json!({"role": "assistant", "timestamp": 42, "content": "first reply", "stopReason": "stop"});
    let first =
        json!({"type": "agent_end", "messages": [message], "hostTurn": {"omp": "a", "turn": 1}});
    let second = json!({"type": "auto_retry_end", "success": false, "finalError": "failed", "hostTurn": {"omp": "a", "turn": 2}});
    let start = json!({"type": "agent_start"});
    let end_message = json!({"type": "message_end", "message": message});
    let mut wire_first = first.clone();
    wire_first["messages"] = json!([{"~sent": "assistant\u{0}42"}]);
    let wire = json!([end_message, wire_first, start, second]);
    r.tab.handle_event("events", Some(&wire));
    let Some(Out::Events { public, host }) = r.out.outs().into_iter().next() else {
        panic!("expected events");
    };
    assert_eq!(
        public,
        vec![
            end_message.clone(),
            json!({"type": "agent_end", "messages": [message]}),
            start.clone(),
            json!({"type": "auto_retry_end", "success": false, "finalError": "failed"}),
        ]
    );
    assert_eq!(host, vec![end_message, first, start, second]);
}

#[tokio::test]
async fn hands_over_a_stamped_re_attach_reading_only_for_the_omp_that_reports_status() {
    let r = rig();
    let reading = json!({
        "running": false,
        "turn": false,
        "hostTurn": {"omp": "a", "turn": 7},
        "lastRun": {"stopReason": "stop", "reply": "finished while offline"},
    });
    r.tab.handle_event("run", Some(&reading));
    status(&r.tab, "ready", json!({"omp": "b"}));
    assert!(r.out.events("hostRun").is_empty());
    r.tab.handle_event("run", Some(&reading));
    status(&r.tab, "ready", json!({"omp": "a"}));
    assert_eq!(r.out.events("hostRun"), vec![reading]);
}

#[tokio::test]
async fn forwards_only_the_reporting_omps_zero_turn_status_as_an_initial_close_stamp() {
    let r = rig();
    let zero = json!({"omp": "a", "turn": 0});
    status(
        &r.tab,
        "ready",
        json!({"omp": "a", "hostTurn": {"omp": "b", "turn": 0}}),
    );
    status(
        &r.tab,
        "ready",
        json!({"omp": "a", "hostTurn": {"omp": "a", "turn": 3}}),
    );
    status(&r.tab, "starting", json!({"omp": "a", "hostTurn": zero}));
    status(&r.tab, "ready", json!({"omp": "a", "hostTurn": zero}));
    let turns: Vec<Turn> = r
        .out
        .outs()
        .into_iter()
        .filter_map(|o| match o {
            Out::Status { turn, .. } => Some(turn),
            _ => None,
        })
        .collect();
    assert_eq!(
        turns,
        vec![Turn::Absent, Turn::Absent, Turn::Absent, Turn::Some(zero)]
    );
}

#[tokio::test]
async fn resets_the_old_omp_before_reporting_its_replacement() {
    for omp in [Some("new"), None] {
        let r = rig();
        r.tab.start();
        settle().await;
        status(&r.tab, "ready", json!({"omp": "old"}));
        drop_and_return(&r, true).await;
        r.out.clear();
        let reading =
            json!({"running": false, "turn": false, "hostTurn": {"omp": "new", "turn": 0}});
        if omp.is_some() {
            r.tab.handle_event("run", Some(&reading));
        }
        let extra = match omp {
            Some(omp) => json!({"omp": omp, "hostTurn": reading["hostTurn"]}),
            None => json!({}),
        };
        status(&r.tab, "ready", extra);
        let mut seen = Vec::new();
        for out in r.out.outs() {
            match out {
                Out::Status { payload, turn, .. } => {
                    seen.push(json!([payload["status"], turn != Turn::Absent]))
                }
                Out::Event { name, arg } if name == "hostRun" => seen.push(arg),
                _ => {}
            }
        }
        let mut expected = vec![json!(["starting", true])];
        if omp.is_some() {
            expected.push(reading.clone());
        }
        expected.push(json!(["ready", omp.is_some()]));
        assert_eq!(seen, expected, "{omp:?}");
    }
}

/// Start on omp `first`, lose the link, re-attach, and return what the page heard from then on.
async fn reattach(first: Option<&str>, attached: bool, again: Option<&str>) -> Vec<String> {
    let r = rig();
    r.tab.start();
    settle().await;
    status(
        &r.tab,
        "ready",
        first.map_or(json!({}), |omp| json!({"omp": omp})),
    );
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    let from = r.out.statuses().len();
    r.link.set_state(LinkState::Online);
    r.link.attach(attached);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    if let Some(again) = again {
        status(&r.tab, "ready", json!({"omp": again}));
    }
    r.out.statuses()[from..]
        .iter()
        .map(|s| {
            let name = s["status"].as_str().unwrap();
            if s.get("reconnecting") == Some(&Value::Bool(true)) {
                format!("{name} (kept)")
            } else {
                name.into()
            }
        })
        .collect()
}

#[tokio::test]
async fn a_re_attach_keeps_or_starts_the_page_over() {
    assert_eq!(
        reattach(Some("omp-1"), true, Some("omp-1")).await,
        ["starting (kept)", "ready"]
    );
    assert_eq!(
        reattach(Some("omp-1"), true, Some("omp-2")).await,
        ["starting (kept)", "starting", "ready"]
    );
    assert_eq!(
        reattach(Some("omp-1"), false, None).await,
        ["starting (kept)", "starting"]
    );
    assert_eq!(
        reattach(None, true, Some("omp-1")).await,
        ["starting", "ready"]
    );
}

#[tokio::test]
async fn reports_a_hosts_refusal_to_re_attach_as_the_hosts_status() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    r.link.set_state(LinkState::Online);
    r.link.handle("tab.open", fail("error", "No workspace"));
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    assert_eq!(r.tab.status(), "error");
    assert!(!r.tab.status_from_link());
    assert_eq!(r.tab.status_payload()["message"], "No workspace");
}

#[tokio::test]
async fn passes_on_a_sessions_hold_and_shows_an_account_wait_as_waiting() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(
        &r.tab,
        "error",
        json!({"statusPayload": {"message": "still open in another omp", "sessionHeld": true}}),
    );
    assert_eq!(r.tab.status_payload()["sessionHeld"], true);
    assert_eq!(r.tab.status(), "error");
    status(
        &r.tab,
        "error",
        json!({"statusPayload": {"needsAccount": true}}),
    );
    assert_eq!(
        r.tab.status_payload(),
        json!({"status": "waiting", "cwd": "/canonical/p", "needsAccount": true})
    );
    status(
        &r.tab,
        "error",
        json!({"statusPayload": {"message": "No workspace"}}),
    );
    assert_eq!(
        r.tab.status_payload(),
        json!({"status": "error", "cwd": "/canonical/p", "message": "No workspace"})
    );
}

#[tokio::test]
async fn hands_the_hosts_refusals_of_a_session_to_the_pool_never_an_error_tab() {
    // session_deleted: the pool drops the tab and remembers the delete.
    let r = rig();
    r.link
        .handle("tab.open", coded("session_deleted", "Session was deleted"));
    r.tab.restart(None, Some("/s/gone.jsonl".into()));
    settle().await;
    assert_eq!(r.out.events("sessionDeleted"), vec![json!("/s/gone.jsonl")]);
    assert!(!r.out.status_names().contains(&"error".to_owned()));

    // Native hosts can send a bare error code without the legacy Electron prefix.
    let r = rig();
    r.link
        .handle("tab.open", fail("session_deleted", "Session was deleted"));
    r.tab.restart(None, Some("/s/removed.jsonl".into()));
    settle().await;
    assert_eq!(
        r.out.events("sessionDeleted"),
        vec![json!("/s/removed.jsonl")]
    );
    assert!(!r.out.status_names().contains(&"error".to_owned()));

    // view_ended: it ends as a view does.
    let r = rig();
    r.link.handle(
        "tab.open",
        coded(
            "view_ended",
            "The tab this one showed was closed on the host",
        ),
    );
    r.tab.restart(None, Some("/s/closed.jsonl".into()));
    settle().await;
    assert_eq!(r.out.events("viewEnded").len(), 1);
    assert!(!r.out.status_names().contains(&"error".to_owned()));

    // session_open_in_tab with and without the holder an older host names none of.
    let holder = json!({"device": "device-y", "rtab": "y1", "name": "Laptop"});
    let r = rig();
    let mut error = LinkError::new(
        "error",
        "[session_open_in_tab] Session is already open in another tab on the host",
    );
    error.holder = Some(holder.clone());
    r.link.handle(
        "tab.open",
        Arc::new(move |_| {
            let error = error.clone();
            Box::pin(async move { Err(error) })
        }),
    );
    r.tab.restart(None, Some("/s/held.jsonl".into()));
    settle().await;
    assert_eq!(r.out.events("shownElsewhere"), vec![holder]);
    assert_eq!(
        r.out.failed_open(),
        json!({"step":"open","code":"session_open_in_tab","holder":true})
    );
    let r = rig();
    r.link.handle(
        "tab.open",
        coded(
            "session_open_in_tab",
            "Session is already open in another tab on the host",
        ),
    );
    r.tab.restart(None, Some("/s/held.jsonl".into()));
    settle().await;
    assert_eq!(r.out.events("shownElsewhere"), vec![Value::Null]);
    assert_eq!(
        r.out.failed_open(),
        json!({"step":"open","code":"session_open_in_tab","holder":false})
    );
    assert!(!r.out.status_names().contains(&"error".to_owned()));
}

#[tokio::test]
async fn a_failed_acquisition_keeps_the_tab_and_logs_only_a_known_reason() {
    for (code, expected) in [
        ("session_mutating", "session_mutating"),
        ("session_start_failed", "session_start_failed"),
        ("session_registration_failed", "session_registration_failed"),
        ("private_host_data", "unknown"),
    ] {
        let r = rig();
        // A native code wins even if the host quoted an older refusal while reporting this one.
        let message =
            "Could not open /private/session for account X after [session_open_in_tab] busy";
        r.link.handle("tab.open", fail(code, message));
        r.tab.restart(None, Some("/private/session".into()));
        settle().await;
        assert_eq!(r.tab.status(), "error");
        assert_eq!(r.tab.status_payload()["message"], message);
        assert!(r.out.events("shownElsewhere").is_empty());
        assert_eq!(r.out.failed_open(), json!({"step":"open","code":expected}));
    }
}

#[tokio::test]
async fn closes_a_finished_momo_worktree_whose_folder_is_gone_and_any_other_folder_stays_an_error()
{
    let missing = || {
        coded(
            "session_folder_missing",
            "The folder this session belongs in no longer exists",
        )
    };
    let mut finished = options();
    finished.cwd = "/Users/kim/.omp/wt/gui-f-07-e-contracts-3795397".into();
    let r = rig_with(finished);
    r.link.handle("tab.open", missing());
    r.tab.restart(None, Some("/s/f07.jsonl".into()));
    settle().await;
    assert_eq!(r.out.events("folderGone").len(), 1);
    assert!(!r.out.status_names().contains(&"error".to_owned()));

    let mut plain = options();
    plain.cwd = "/tmp/scratch-3".into();
    let r = rig_with(plain);
    r.link.handle("tab.open", missing());
    r.tab.restart(None, Some("/s/scratch.jsonl".into()));
    settle().await;
    assert!(r.out.events("folderGone").is_empty());
    assert_eq!(r.out.status_names().last().unwrap(), "error");

    assert!(is_momo_worktree_folder(
        "/Users/kim/momo/workspaces/repo/agent-1"
    ));
    assert!(is_momo_worktree_folder(
        "C:\\Users\\kim\\Momo\\Workspaces\\repo\\agent-1"
    ));
    assert!(!is_momo_worktree_folder(
        "/Users/kim/Momo/workspaces/repo/agent-1"
    ));
    assert!(!is_momo_worktree_folder("/Users/kim/momo/workspaces/repo"));
}

#[tokio::test]
async fn hands_on_the_open_asks_the_host_re_sends_with_each_re_attach() {
    let r = rig();
    let ask =
        json!({"type": "extension_ui_request", "id": "ask-1", "method": "ask", "questions": []});
    let approval = json!({"type": "extension_ui_request", "id": "ok-1", "method": "select", "title": "Allow tool: x", "options": []});
    let host_asks = Arc::new(Mutex::new(json!([ask])));
    r.link.attach(true);
    let (tab, asks) = (Arc::downgrade(&r.tab), host_asks.clone());
    // The host still holds the tab: it sends the live status and its omp's open asks ahead of the answer.
    r.link.handle(
        "tab.open",
        Arc::new(move |params| {
            let tab = tab.upgrade().unwrap();
            status(&tab, "ready", json!({}));
            tab.handle_event("openAsks", Some(&asks.lock().unwrap().clone()));
            let cwd = format!("/canonical{}", params["cwd"].as_str().unwrap());
            Box::pin(async move { Ok(json!({"cwd": cwd, "kind": "agent", "attached": true})) })
        }),
    );
    r.tab.start();
    settle().await;
    assert_eq!(r.out.events("openAsks"), vec![json!([ask])]);

    let reconnect = |asks: Value| {
        *host_asks.lock().unwrap() = asks;
        r.link.set_state(LinkState::Offline);
        r.tab.link_state_changed(LinkState::Offline);
        r.link.set_state(LinkState::Online);
        r.out.clear();
        r.tab.link_state_changed(LinkState::Online);
    };
    reconnect(json!([approval]));
    settle().await;
    let seen: Vec<String> = r
        .out
        .outs()
        .into_iter()
        .filter_map(|o| match o {
            Out::Status { payload, .. } => Some(payload["status"].as_str().unwrap().to_owned()),
            Out::Event { name, .. } if name == "openAsks" => Some(name),
            _ => None,
        })
        .collect();
    assert_eq!(seen, ["starting", "ready", "openAsks"]);
    assert_eq!(r.out.events("openAsks"), vec![json!([approval])]);
    reconnect(json!([]));
    settle().await;
    assert_eq!(r.out.events("openAsks"), vec![json!([])]);

    // A list naming a non-blocking request, an entry without an id, or no list replaces nothing.
    for bad in [
        json!([ask, {"type": "extension_ui_request", "id": "n", "method": "notify", "message": "hi"}]),
        json!([{"type": "extension_ui_request", "method": "confirm"}]),
        json!({"id": "ask-1"}),
    ] {
        reconnect(bad);
        settle().await;
        assert!(r.out.events("openAsks").is_empty());
    }
}

#[tokio::test]
async fn hands_on_the_sign_ins_the_host_reports_running_and_ignores_a_malformed_report() {
    let r = rig();
    r.tab
        .handle_event("signIn", Some(&json!({"active": ["anthropic"]})));
    r.tab.handle_event(
        "signIn",
        Some(&json!({"active": [], "ended": {"providerId": "anthropic", "error": null}})),
    );
    r.tab
        .handle_event("signIn", Some(&json!({"active": "anthropic"})));
    r.tab.handle_event(
        "signIn",
        Some(&json!({"active": [], "ended": {"providerId": "anthropic"}})),
    );
    assert_eq!(
        r.out.events("signIn"),
        vec![
            json!({"active": ["anthropic"]}),
            json!({"active": [], "ended": {"providerId": "anthropic", "error": null}}),
        ]
    );
}

#[tokio::test]
async fn reads_an_unreachable_host_as_reconnecting_refuses_commands_and_comes_back_up() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.tab.handle_event(
        "session",
        Some(&json!({"sessionId": "s1", "sessionFile": "/s/one.jsonl"})),
    );
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    assert_eq!(r.tab.status(), "starting");
    assert!(r.tab.offline());
    assert!(!r.tab.process_alive());
    assert_eq!(
        r.out.statuses().last().unwrap(),
        &json!({"status": "starting", "cwd": "/canonical/p", "reconnecting": true, "message": "Device offline"})
    );
    // Flapping between connecting and offline during backoff reports once.
    r.tab.link_state_changed(LinkState::Connecting);
    r.tab.link_state_changed(LinkState::Offline);
    let offline = r
        .out
        .statuses()
        .into_iter()
        .filter(|s| s.get("message") == Some(&json!("Device offline")))
        .count();
    assert_eq!(offline, 1);
    let refused = r
        .tab
        .command(json!({"type": "get_state"}), None)
        .await
        .unwrap_err();
    assert_eq!(refused.code, "remote_offline");

    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    // A re-open carries the session the host reported.
    let open = r
        .link
        .sent()
        .into_iter()
        .rev()
        .find(|s| s.method == "tab.open")
        .unwrap();
    assert_eq!(open.params["sessionPath"], "/s/one.jsonl");
    status(&r.tab, "ready", json!({}));
    assert_eq!(r.tab.status(), "ready");
    assert!(!r.out.status_names().contains(&"error".to_owned()));
}

#[tokio::test]
async fn preserves_a_host_refusal_and_tells_a_lost_reply_from_an_oversized_submission() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    for kind in ["prompt", "steer", "follow_up", "agent_control_aside"] {
        let refusal = json!({"type": "response", "command": kind, "success": false, "code": "invalid_params", "error": "invalid image"});
        r.link.handle("tab.command", answer(refusal));
        let response = r
            .tab
            .command(json!({"type": kind, "message": "look"}), None)
            .await
            .unwrap();
        assert_eq!(response["code"], "invalid_params");
        for code in ["too_large", "timeout", "remote_offline"] {
            r.link.handle("tab.command", fail(code, code));
            let response = r
                .tab
                .command(json!({"type": kind, "message": "look"}), None)
                .await
                .unwrap();
            let expected = if code == "too_large" {
                "preflight_rejected"
            } else {
                "rpc_delivery_unknown"
            };
            assert_eq!(response["code"], expected, "{kind} {code}");
        }
    }
}

#[tokio::test]
async fn refuses_a_users_answer_while_the_link_is_down_so_its_card_stays_answerable() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    let before = r.link.sent().len();
    let answer = json!({"type": "extension_ui_response", "id": "x", "confirmed": true});
    let Err(refused) = r.tab.send_side_channel(answer.clone()) else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.code, "remote_offline");
    assert_eq!(r.link.sent().len(), before);

    drop_and_return(&r, true).await;
    let SideChannel::Sending(sent) = r.tab.send_side_channel(answer.clone()).unwrap() else {
        panic!("expected a send");
    };
    sent.await.unwrap();
    let last = r.link.sent().pop().unwrap();
    assert_eq!(last.method, "tab.sideChannel");
    assert_eq!(last.params, json!({"rtab": "tab-1", "frame": answer}));
}

#[tokio::test]
async fn keeps_replies_to_the_hosts_tool_calls_through_a_drop_and_sends_them_once_re_attached() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    assert!(matches!(
        r.tab
            .send_side_channel(json!({"type": "host_tool_result", "id": "ht-1"})),
        Ok(SideChannel::Queued)
    ));
    assert!(matches!(
        r.tab
            .send_side_channel(json!({"type": "host_uri_result", "id": "hu-1", "isError": true})),
        Ok(SideChannel::Queued)
    ));
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    let frames: Vec<Value> = r
        .link
        .sent()
        .into_iter()
        .filter(|s| s.method == "tab.sideChannel")
        .map(|s| s.params["frame"].clone())
        .collect();
    assert_eq!(
        frames,
        vec![
            json!({"type": "host_tool_result", "id": "ht-1"}),
            json!({"type": "host_uri_result", "id": "hu-1", "isError": true})
        ]
    );
}

#[tokio::test]
async fn drops_those_replies_when_the_host_started_a_new_omp() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    let _ = r
        .tab
        .send_side_channel(json!({"type": "host_tool_result", "id": "ht-1"}));
    drop_and_return(&r, false).await;
    assert!(!r.link.methods().contains(&"tab.sideChannel".to_owned()));
}

#[tokio::test]
async fn keeps_at_most_64_replies_for_a_link_that_stays_down() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    for i in 0..70 {
        let _ = r
            .tab
            .send_side_channel(json!({"type": "host_tool_result", "id": format!("ht-{i}")}));
    }
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    let ids: Vec<Value> = r
        .link
        .sent()
        .into_iter()
        .filter(|s| s.method == "tab.sideChannel")
        .map(|s| s.params["frame"]["id"].clone())
        .collect();
    assert_eq!(ids.len(), MAX_QUEUED_FRAMES);
    assert_eq!(ids[0], "ht-6");
}

#[tokio::test]
async fn keeps_a_reply_the_link_dropped_under_for_the_next_link() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.handle(
        "tab.sideChannel",
        fail("remote_offline", "host-b is offline"),
    );
    let SideChannel::Sending(sent) = r
        .tab
        .send_side_channel(json!({"type": "host_tool_result", "id": "ht-1"}))
        .unwrap()
    else {
        panic!("expected a send");
    };
    sent.await.unwrap();
    r.link.unhandle("tab.sideChannel");
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    let before = r.link.sent().len();
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    let frames: Vec<Value> = r.link.sent()[before..]
        .iter()
        .filter(|s| s.method == "tab.sideChannel")
        .map(|s| s.params["frame"].clone())
        .collect();
    assert_eq!(
        frames,
        vec![json!({"type": "host_tool_result", "id": "ht-1"})]
    );
}

#[tokio::test]
async fn rejects_a_users_answer_the_link_drops_mid_send_and_one_the_host_refuses() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    let answer = json!({"type": "extension_ui_response", "id": "x", "confirmed": true});
    let send = |r: &Rig| match r.tab.send_side_channel(answer.clone()).unwrap() {
        SideChannel::Sending(sent) => sent,
        _ => panic!("expected a send"),
    };
    r.link.handle(
        "tab.sideChannel",
        fail("remote_offline", "host-b is offline"),
    );
    assert_eq!(send(&r).await.unwrap_err().code, "remote_offline");
    r.link
        .handle("tab.sideChannel", fail("error", "Unknown tab"));
    assert_eq!(send(&r).await.unwrap_err().message, "Unknown tab");
    r.link.unhandle("tab.sideChannel");
    send(&r).await.unwrap();
}

#[tokio::test]
async fn sends_an_answer_only_after_the_host_finished_re_attaching_the_tab() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    let (reopen, reopened) = oneshot::channel::<Value>();
    let reopened = Arc::new(Mutex::new(Some(reopened)));
    r.link.handle(
        "tab.open",
        Arc::new(move |_| {
            let wait = reopened.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(wait.await.unwrap()) })
        }),
    );
    r.link.set_state(LinkState::Online);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    let SideChannel::Sending(sent) = r
        .tab
        .send_side_channel(json!({"type": "extension_ui_response", "id": "x", "value": "a"}))
        .unwrap()
    else {
        panic!("expected a send");
    };
    let sent = tokio::spawn(sent);
    settle().await;
    assert_eq!(r.link.methods().last().unwrap(), "tab.open");
    reopen
        .send(json!({"cwd": "/canonical/p", "kind": "agent", "attached": true}))
        .unwrap();
    sent.await.unwrap().unwrap();
    assert_eq!(r.link.methods().last().unwrap(), "tab.sideChannel");
}

#[tokio::test]
async fn closes_its_host_tab_on_dispose_or_hands_the_close_to_its_owner() {
    let online = rig();
    online.tab.start();
    settle().await;
    online.tab.dispose();
    settle().await;
    assert_eq!(online.link.methods().last().unwrap(), "tab.close");
    assert!(online.out.deferred().is_empty());

    let offline = rig();
    offline.tab.start();
    settle().await;
    status(&offline.tab, "ready", json!({}));
    offline.link.set_state(LinkState::Offline);
    offline.tab.link_state_changed(LinkState::Offline);
    offline.tab.dispose();
    assert_eq!(offline.out.deferred(), ["tab-1"]);

    // The link drops under the close itself.
    let dropping = rig();
    dropping.tab.start();
    settle().await;
    dropping
        .link
        .handle("tab.close", fail("remote_offline", "host-b is offline"));
    dropping.tab.dispose();
    settle().await;
    assert_eq!(dropping.out.deferred(), ["tab-1"]);

    // A tab never opened on the host has nothing to close there.
    let unopened = rig();
    unopened.link.set_state(LinkState::Offline);
    unopened.tab.dispose();
    assert!(unopened.out.deferred().is_empty());
}

fn expected_turn() -> Value {
    json!({"omp": "omp-1", "turn": 3})
}

#[tokio::test]
async fn keeps_the_tab_callable_when_the_host_refuses_the_close() {
    for refusal in [json!(false), json!("yes"), json!({})] {
        let r = rig();
        r.tab.start();
        settle().await;
        status(&r.tab, "ready", json!({"omp": "omp-1"}));
        r.link.handle("tab.close", answer(refusal));
        assert!(!r.tab.close_host_turn(Some(expected_turn())).await);
        assert_eq!(
            r.link.sent().last().unwrap().params,
            json!({"rtab": "tab-1", "expectedTurn": expected_turn()})
        );
        assert_eq!(
            r.tab
                .command(json!({"type": "get_state"}), None)
                .await
                .unwrap()["success"],
            true
        );
        assert_eq!(r.out.disposed(), 0);
        assert!(r.out.deferred().is_empty());
        r.tab.dispose();
        assert_eq!(
            r.link.sent().last().unwrap().params,
            json!({"rtab": "tab-1"})
        );
    }
}

#[tokio::test]
async fn accepts_a_close_once_without_a_second_close_on_disposal() {
    for accept in [json!(true), Value::Null] {
        let r = rig();
        r.tab.start();
        settle().await;
        let stamp = if accept == json!(true) {
            Some(expected_turn())
        } else {
            None
        };
        status(
            &r.tab,
            "ready",
            if stamp.is_some() {
                json!({"omp": "omp-1"})
            } else {
                json!({})
            },
        );
        r.link.handle("tab.close", answer(accept));
        assert!(r.tab.close_host_turn(stamp.clone()).await);
        assert!(!r.tab.takes_commands());
        let refused = r
            .tab
            .command(json!({"type": "get_state"}), None)
            .await
            .unwrap_err();
        assert_eq!(refused.code, "sidecar_not_connected");
        assert!(r.tab.close_host_turn(stamp.clone()).await);
        assert!(
            !r.tab
                .close_host_turn(Some(json!({"omp": "omp-1", "turn": 4})))
                .await
        );
        assert!(
            !r.tab
                .close_host_turn(Some(json!({"omp": "replacement", "turn": 3})))
                .await
        );
        r.tab.dispose();
        assert_eq!(r.out.disposed(), 1);
        let closes: Vec<Value> = r
            .link
            .sent()
            .into_iter()
            .filter(|s| s.method == "tab.close")
            .map(|s| s.params)
            .collect();
        assert_eq!(
            closes,
            vec![json!({"rtab": "tab-1", "expectedTurn": stamp.unwrap_or(Value::Null)})]
        );
        assert!(r.out.deferred().is_empty());
    }
}

#[tokio::test]
async fn does_not_reuse_a_close_acceptance_after_a_restart_or_relink() {
    for relink in [false, true] {
        let r = rig();
        r.tab.start();
        settle().await;
        status(&r.tab, "ready", json!({"omp": "omp-1"}));
        r.link.handle("tab.close", answer(json!(true)));
        assert!(r.tab.close_host_turn(Some(expected_turn())).await);
        let current = if relink {
            FakeLink::new()
        } else {
            r.link.clone()
        };
        current.handle("tab.close", answer(json!(false)));
        if relink {
            r.tab.relink(current.clone());
        } else {
            r.tab.restart(None, None);
        }
        settle().await;
        assert!(!r.tab.close_host_turn(Some(expected_turn())).await);
        assert_eq!(
            current.sent().last().unwrap().params,
            json!({"rtab": "tab-1", "expectedTurn": expected_turn()})
        );
        r.tab.dispose();
        let expected = if relink {
            json!({"rtab": "tab-1", "expectedTurn": expected_turn()})
        } else {
            json!({"rtab": "tab-1"})
        };
        assert_eq!(current.sent().last().unwrap().params, expected);
    }
}

#[tokio::test]
async fn close_if_idle_fails_closed_on_legacy_hosts_and_suppresses_a_duplicate_close() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({"omp": "omp-1"}));
    r.link.handle(
        "tab.closeIfIdle",
        coded("unsupported", "Unknown method tab.closeIfIdle"),
    );
    assert!(!r.tab.close_host_if_idle().await);
    assert_eq!(r.link.sent().last().unwrap().method, "tab.closeIfIdle");
    assert_eq!(
        r.tab
            .command(json!({"type": "get_state"}), None)
            .await
            .unwrap()["success"],
        true
    );
    for refusal in [Value::Null, json!(false)] {
        r.link.handle("tab.closeIfIdle", answer(refusal));
        assert!(!r.tab.close_host_if_idle().await);
    }
    assert_eq!(r.out.disposed(), 0);
    r.link.handle("tab.closeIfIdle", answer(json!(true)));
    assert!(r.tab.close_host_if_idle().await);
    assert!(!r.tab.takes_commands());
    r.tab.dispose();
    assert_eq!(r.out.disposed(), 1);
    assert!(!r.link.methods().contains(&"tab.close".to_owned()));

    // Viewing an idle host-window tab also closes through tab.closeIfIdle.
    let viewed = rig();
    viewed.link.handle(
        "tab.open",
        answer(json!({"cwd": "/repo", "kind": "agent", "attached": false, "viewing": true})),
    );
    viewed.tab.start();
    settle().await;
    assert!(viewed.tab.shared());
    assert_eq!(viewed.out.events("shared").len(), 1);
    viewed.link.handle("tab.closeIfIdle", answer(json!(true)));
    assert!(viewed.tab.close_host_if_idle().await);
    viewed.tab.dispose();
    assert!(!viewed.link.methods().contains(&"tab.close".to_owned()));
}

#[tokio::test]
async fn does_not_retry_a_dropped_or_offline_close_when_the_link_returns() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({"omp": "omp-1"}));
    let (link, tab) = (r.link.clone(), Arc::downgrade(&r.tab));
    r.link.handle(
        "tab.close",
        Arc::new(move |_| {
            link.set_state(LinkState::Offline);
            tab.upgrade()
                .unwrap()
                .link_state_changed(LinkState::Offline);
            Box::pin(async { Err(LinkError::new("error", "[remote_offline] lost")) })
        }),
    );
    assert!(!r.tab.close_host_turn(Some(expected_turn())).await);
    assert!(!r.tab.close_host_turn(Some(expected_turn())).await);
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    assert_eq!(
        r.tab
            .command(json!({"type": "get_state"}), None)
            .await
            .unwrap()["success"],
        true
    );
    assert_eq!(
        r.link
            .methods()
            .iter()
            .filter(|m| *m == "tab.close")
            .count(),
        1
    );
    assert!(r.out.deferred().is_empty());
}

#[tokio::test]
async fn does_not_bind_an_old_links_late_acceptance_to_a_reopened_tab() {
    let r = rig();
    r.tab.start();
    settle().await;
    let (ack, acked) = oneshot::channel::<Value>();
    let acked = Arc::new(Mutex::new(Some(acked)));
    r.link.handle(
        "tab.close",
        Arc::new(move |_| {
            let wait = acked.lock().unwrap().take().unwrap();
            Box::pin(async move { Ok(wait.await.unwrap()) })
        }),
    );
    let tab = r.tab.clone();
    let closing = tokio::spawn(async move { tab.close_host_turn(Some(expected_turn())).await });
    settle().await;
    assert!(!r.tab.close_host_turn(None).await);
    assert_eq!(
        r.link
            .methods()
            .iter()
            .filter(|m| *m == "tab.close")
            .count(),
        1
    );
    let replacement = FakeLink::new();
    r.tab.relink(replacement.clone());
    settle().await;
    ack.send(json!(true)).unwrap();
    assert!(!closing.await.unwrap());
    assert_eq!(
        r.tab
            .command(json!({"type": "get_state"}), None)
            .await
            .unwrap()["success"],
        true
    );
    r.tab.dispose();
    assert_eq!(
        replacement.sent().last().unwrap().params,
        json!({"rtab": "tab-1"})
    );
}

#[tokio::test]
async fn leaves_its_host_tab_running_when_the_app_quits_with_its_work_to_continue() {
    let quitting = Arc::new(AtomicBool::new(true));
    let with_quit = || {
        let mut o = options();
        let q = quitting.clone();
        o.keep_on_host = Arc::new(move || q.load(Ordering::SeqCst));
        rig_with(o)
    };
    let online = with_quit();
    online.tab.start();
    settle().await;
    status(&online.tab, "ready", json!({}));
    online.tab.dispose();
    settle().await;
    assert!(!online.link.methods().contains(&"tab.close".to_owned()));
    assert!(online.out.deferred().is_empty());

    let offline = with_quit();
    offline.tab.start();
    settle().await;
    offline.link.set_state(LinkState::Offline);
    offline.tab.link_state_changed(LinkState::Offline);
    offline.tab.dispose();
    assert!(offline.out.deferred().is_empty());

    quitting.store(false, Ordering::SeqCst);
    let closed = with_quit();
    closed.tab.start();
    settle().await;
    closed.tab.dispose();
    settle().await;
    assert_eq!(closed.link.methods().last().unwrap(), "tab.close");
}

#[tokio::test]
async fn passes_on_the_hosts_delete_of_its_session() {
    let r = rig();
    r.tab
        .handle_event("sessionDeleted", Some(&json!("/s/one.jsonl")));
    r.tab.handle_event("sessionDeleted", Some(&json!(7)));
    r.tab.handle_event("viewEnded", None);
    assert_eq!(r.out.events("sessionDeleted"), vec![json!("/s/one.jsonl")]);
    assert_eq!(r.out.events("viewEnded").len(), 1);
}

#[tokio::test]
async fn resumes_when_the_link_returns_re_attaching_or_restarting_on_the_newest_session() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.tab.handle_event(
        "session",
        Some(&json!({"sessionId": "s1", "sessionFile": "/s/one.jsonl"})),
    );
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    r.link.set_state(LinkState::Online);
    r.link.attach(true);
    let before = r.link.sent().len();
    r.tab.link_state_changed(LinkState::Online);
    assert_eq!(r.tab.status(), "starting");
    settle().await;
    let methods: Vec<String> = r.link.sent()[before..]
        .iter()
        .map(|s| s.method.clone())
        .collect();
    assert_eq!(methods, ["tab.open", "tab.shown"]);
    assert_eq!(r.link.sent()[before].params["sessionPath"], "/s/one.jsonl");
    status(&r.tab, "ready", json!({}));
    assert!(!r.tab.offline());

    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    r.link.set_state(LinkState::Online);
    r.link.attach(false);
    let later = r.link.sent().len();
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    let methods: Vec<String> = r.link.sent()[later..]
        .iter()
        .map(|s| s.method.clone())
        .collect();
    assert_eq!(methods, ["tab.open", "tab.shown", "tab.start"]);
}

#[tokio::test]
async fn never_brings_up_a_tab_nobody_started_and_disposes_once() {
    let r = rig();
    r.link.set_state(LinkState::Offline);
    r.tab.link_state_changed(LinkState::Offline);
    r.link.set_state(LinkState::Online);
    r.tab.link_state_changed(LinkState::Online);
    settle().await;
    assert_eq!(r.tab.status(), "asleep");
    assert!(r.link.sent().is_empty());
    r.tab.start();
    settle().await;
    r.tab.dispose();
    assert_eq!(r.link.methods().last().unwrap(), "tab.close");
    assert_eq!(r.out.disposed(), 1);
    r.tab.dispose();
    assert_eq!(r.out.disposed(), 1);
}

#[tokio::test]
async fn mirrors_the_hosts_connection_wait_and_sends_the_users_cancel() {
    let r = rig();
    r.tab.start();
    settle().await;
    r.tab.handle_event("awaitingConnection", Some(&json!(true)));
    r.tab
        .handle_event("awaitingConnection", Some(&json!("yes")));
    r.tab
        .handle_event("awaitingConnection", Some(&json!(false)));
    assert_eq!(
        r.out.events("awaitingConnection"),
        vec![json!(true), json!(false)]
    );
    r.tab.cancel_host_wait().await.unwrap();
    let last = r.link.sent().pop().unwrap();
    assert_eq!(
        (last.method.as_str(), last.params),
        ("tab.cancelWait", json!({"rtab": "tab-1"}))
    );
    r.link.set_state(LinkState::Offline);
    assert_eq!(
        r.tab.cancel_host_wait().await.unwrap_err().code,
        "remote_offline"
    );
}

#[tokio::test]
async fn mirrors_the_hosts_scheduled_retry_by_this_computers_clock() {
    let _serial = clock::TEST_CLOCK.lock().await;
    let r = rig();
    let before = clock::now_ms() as f64;
    r.tab.handle_event(
        "scheduledRetry",
        Some(&json!({"remainingMs": 30_000, "attempt": 1})),
    );
    let after = clock::now_ms() as f64;
    r.tab.handle_event(
        "scheduledRetry",
        Some(&json!({"remainingMs": -5, "attempt": 1})),
    );
    r.tab
        .handle_event("scheduledRetry", Some(&json!({"at": 5, "attempt": 1})));
    r.tab.handle_event("scheduledRetry", Some(&Value::Null));
    let retries = r.out.events("scheduledRetry");
    assert_eq!(retries.len(), 2);
    let at = retries[0]["at"].as_f64().unwrap();
    assert!(at >= before + 30_000.0 && at <= after + 30_000.0);
    assert_eq!(retries[0]["attempt"], 1);
    assert!(retries[0].get("limit").is_none());
    assert_eq!(retries[1], Value::Null);
}

#[tokio::test]
async fn command_admission_distinguishes_a_failed_tab_from_a_lost_link() {
    let r = rig();
    let refusal = |pool| r.tab.command_refusal(pool).map(|e| e.code);
    assert_eq!(refusal("ready").as_deref(), Some("sidecar_not_connected"));
    for state in ["starting", "restarting", "error", "exited", "ready"] {
        status(&r.tab, state, json!({}));
        let expected = match state {
            "ready" => None,
            "starting" | "restarting" => Some("sidecar_not_ready"),
            _ => Some("sidecar_not_connected"),
        };
        assert_eq!(refusal("ready").as_deref(), expected, "{state}");
    }
    assert_eq!(refusal("starting").as_deref(), Some("sidecar_not_ready"));
    assert_eq!(refusal("error").as_deref(), Some("sidecar_not_connected"));
    r.link.set_state(LinkState::Connecting);
    assert_eq!(refusal("ready").as_deref(), Some("sidecar_not_ready"));
    r.link.set_state(LinkState::Offline);
    assert_eq!(refusal("error").as_deref(), Some("remote_offline"));
    assert!(r.link.methods().is_empty());
}

#[tokio::test]
async fn retry_after_a_refused_open_joins_a_new_host_view_without_restarting_its_owner() {
    for viewing in [false, true] {
        let r = rig();
        let retry = || r.tab.restart(None, Some("/s/one.jsonl".into()));
        r.link.handle("tab.open", fail("session_mutating", "Busy"));
        retry();
        settle().await;
        assert_eq!(r.tab.status(), "error");

        r.link.unhandle("tab.open");
        if viewing {
            // Another window opened the session before the retry. The host replays
            // its live status before answering the viewer's open.
            let tab = Arc::downgrade(&r.tab);
            r.link.handle(
                "tab.open",
                Arc::new(move |_| {
                    status(&tab.upgrade().unwrap(), "ready", json!({}));
                    Box::pin(async {
                        Ok(json!({"cwd":"/p","kind":"agent","attached":true,"viewing":true}))
                    })
                }),
            );
            r.link
                .handle("tab.restart", fail("remote_blocked", "Owner only"));
        }
        retry();
        settle().await;
        assert_eq!(r.tab.shared(), viewing);
        if viewing {
            assert_eq!(r.tab.status(), "ready");
            assert_eq!(r.link.methods(), ["tab.open", "tab.open"]);
            // A second click now has a cached open. It must still ask for the
            // owner's current status, never try to restart the owner's process.
            r.tab
                .restart(Some("/other".into()), Some("/s/other.jsonl".into()));
            retry();
            settle().await;
            assert_eq!(r.tab.status(), "ready");
            assert_eq!(r.link.methods(), ["tab.open", "tab.open", "tab.open"]);
            let requests = r.link.sent();
            let last = requests.iter().rfind(|s| s.method == "tab.open").unwrap();
            assert_eq!(last.params["sessionPath"], "/s/one.jsonl");
            assert_eq!(last.params["cwd"], "/p");
            assert!(r.tab.shared());
            assert!(r.tab.command_refusal("ready").is_none());
            let pick = json!({"type":"set_model","modelId":"fixture"});
            r.link.handle(
                "tab.command",
                answer(json!({"type":"response","command":"set_model","success":true})),
            );
            let response = r.tab.command(pick.clone(), None).await.unwrap();
            assert_eq!(response["success"], true);
            assert_eq!(r.link.sent().last().unwrap().params["command"], pick);
            // A real access refusal on refresh still stands.
            r.link.handle("tab.open", fail("remote_blocked", "Denied"));
            retry();
            settle().await;
            assert_eq!(r.tab.status(), "error");
            assert_eq!(
                r.tab.command_refusal("error").unwrap().code,
                "sidecar_not_connected"
            );
        } else {
            assert_eq!(r.link.methods(), ["tab.open", "tab.open", "tab.start"]);
        }
    }
}

#[tokio::test]
async fn starts_a_restored_tab_on_its_session_without_restarting_the_omp_a_host_still_runs() {
    let r = rig();
    r.link.attach(true);
    r.tab.restart(None, Some("/s/one.jsonl".into()));
    settle().await;
    assert_eq!(r.link.methods(), ["tab.open"]);
    assert_eq!(r.link.sent()[0].params["sessionPath"], "/s/one.jsonl");
    status(&r.tab, "ready", json!({}));
    r.tab.restart(None, Some("/s/one.jsonl".into()));
    settle().await;
    assert_eq!(r.link.methods(), ["tab.open", "tab.restart"]);
}

#[tokio::test]
async fn follows_the_hosts_resume_handle_and_learns_a_fresh_tabs_backend() {
    let backend = json!({"kind": "direct_api", "provider": "anthropic"});
    let id = "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";
    let handle = |title: &str| json!({"backend": backend, "nativeId": id, "cwd": "/p", "metadata": {"sessionTitle": title, "sessionTitleSource": "user"}});
    let mut o = options();
    o.backend = Some(backend.clone());
    o.resume_handle = Some(handle("A"));
    let r = rig_with(o);
    r.tab.restart(None, Some(id.into()));
    settle().await;
    r.tab.handle_event("resumeHandle", Some(&handle("B")));
    assert_eq!(r.out.events("resumeHandle"), vec![handle("B")]);
    // The backend was known: nothing new to resolve.
    assert!(r.out.events("backendResolved").is_empty());
    let before = r.link.sent().len();
    drop_and_return(&r, false).await;
    let open = r.link.sent()[before..]
        .iter()
        .find(|s| s.method == "tab.open")
        .unwrap()
        .params
        .clone();
    assert_eq!(open["sessionPath"], id);
    assert_eq!(open["resumeHandle"], handle("B"));
    assert_eq!(open["backend"], backend);

    // A fresh tab learns its backend from its first handle.
    let r = rig();
    r.tab.handle_event("resumeHandle", Some(&handle("A")));
    assert_eq!(r.out.events("backendResolved"), vec![backend.clone()]);
    assert_eq!(r.tab.backend(), Some(backend));
}

#[tokio::test]
async fn hands_the_host_a_saved_title_cut_to_what_tab_open_takes() {
    let mut o = options();
    o.session_title = Some(("  Named  ".into(), "user".into()));
    let r = rig_with(o);
    r.tab.start();
    settle().await;
    let open = r.link.sent()[0].params.clone();
    assert_eq!(
        (
            open["sessionTitle"].as_str(),
            open["sessionTitleSource"].as_str()
        ),
        (Some("Named"), Some("user"))
    );
    // A host rename becomes what a later open carries.
    r.tab.handle_event(
        "sessionInfoUpdate",
        Some(&json!({"title": "Renamed", "titleSource": "auto"})),
    );
    drop_and_return(&r, true).await;
    let open = r
        .link
        .sent()
        .into_iter()
        .rev()
        .find(|s| s.method == "tab.open")
        .unwrap()
        .params;
    assert_eq!(
        (
            open["sessionTitle"].as_str(),
            open["sessionTitleSource"].as_str()
        ),
        (Some("Renamed"), Some("auto"))
    );

    let long = format!("{}😀tail", "a".repeat(MAX_OPEN_TITLE_CHARS - 1));
    let cut = open_title_text(&long);
    assert_eq!(cut.encode_utf16().count(), MAX_OPEN_TITLE_CHARS - 1);
}

#[tokio::test]
async fn sends_each_deferred_close_once_the_link_is_back_and_keeps_one_the_link_refuses() {
    let closes = Arc::new(PendingTabCloses::default());
    closes.defer("a");
    closes.defer("b");
    closes.defer("c");
    closes.cancel("c");
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let record = |refuse: Option<&'static str>| {
        let sent = sent.clone();
        move |rtab: &str| -> BoxFuture<'static, Result<Value, LinkError>> {
            sent.lock().unwrap().push(rtab.into());
            let refused = Some(rtab) == refuse;
            Box::pin(async move {
                if refused {
                    Err(LinkError::new("remote_offline", "offline"))
                } else {
                    Ok(Value::Null)
                }
            })
        }
    };
    closes.flush(record(Some("b")));
    settle().await;
    assert_eq!(*sent.lock().unwrap(), ["a", "b"]);
    sent.lock().unwrap().clear();
    closes.flush(record(None));
    settle().await;
    assert_eq!(*sent.lock().unwrap(), ["b"]);
    closes.flush(record(None));
    settle().await;
    assert_eq!(*sent.lock().unwrap(), ["b"]);
}

#[tokio::test]
async fn pairs_a_worker_with_its_opener_without_changing_the_bridge_command() {
    let r = rig();
    r.tab.start();
    settle().await;
    status(&r.tab, "ready", json!({}));
    r.tab
        .command(
            json!({"type":"agent_control_worker","from":"home","reportOpener":"parent"}),
            None,
        )
        .await
        .unwrap();
    let sent = r
        .link
        .sent()
        .into_iter()
        .find(|s| s.method == "tab.command")
        .unwrap();
    assert_eq!(sent.params["reportOpener"], "parent");
    assert_eq!(
        sent.params["command"],
        json!({"type":"agent_control_worker","from":"home"})
    );
}
