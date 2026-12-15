use super::super::{
    Files, JournalFile, desktop,
    host::Caps,
    tests::{play_main, port_for},
    tuning::Tuning,
};
use super::{budget::*, result::*, *};
use crate::agentctl::journal::{
    ptc::{Identity, Journal},
    system_clock,
};
use serde_json::json;

fn read(id: usize) -> Value {
    json!({"id":format!("s{id}"),"tool":"momo_sessions","args":{},"group":"g"})
}
fn parent(id: &str) -> CallId {
    CallId {
        id: id.into(),
        resent: false,
        local_session: None,
    }
}

#[test]
fn strict_preflight_rejects_forged_authority_unknown_fields_and_cycles() {
    let parse =
        |args: Value| desktop::args::parse(&json!({"tool":"momo_ptc","args":args,"loose":true}));
    assert_eq!(parse(json!({"steps":[read(0)]}))["ok"], true);
    let mut invalid = vec![
        json!({"steps":[]}),
        json!({"steps":[read(0),read(0)]}),
        json!({"steps":[read(0)],"caller":"bot1"}),
        json!({"steps":[read(0)],"timeout_ms":"1"}),
        json!({"steps":[read(0)],"timeout_ms":120001}),
        json!({"steps":[read(0)],"select":["s0/title"]}),
        json!({"steps":[read(0)],"select":vec!["s0/count";17]}),
        json!({"steps":[{"id":"a","tool":"momo_sessions","args":{},"caller":{}}]}),
        json!({"steps":[{"id":"a","tool":"momo_item","args":{"action":{"$from":"a/id"}}}]}),
        json!({"steps":[{"id":"a","tool":"momo_merge","args":{"session":{"$from":"b/ids/0"}}},
                        {"id":"b","tool":"momo_sessions","args":{"query":{"$from":"a/sha"}}}]}),
        json!({"steps":[read(0),{"id":"m","tool":"momo_merge","args":{"session":"x","force":true}}]}),
        json!({"steps":[read(0),{"id":"m","tool":"momo_merge","args":{"session":{"$from":"s0/ids/0","other":true}}}]}),
        json!({"steps":[read(0),{"id":"x","tool":"momo_session_open","args":{"sessions":[{},{}]}}]}),
        json!({"steps":[read(0),{"id":"x","tool":"momo_session_open","args":{"worktree":{"unknown":true}}}]}),
        json!({"steps":[read(0),{"id":"x","tool":"momo_session_open","args":{},"when":{"at":"s0/count","eq":1,"extra":true}}]}),
    ];
    for tool in [
        "momo_ptc",
        "momo_app",
        "momo_bot",
        "momo_skill",
        "gui_visualize",
        "gui_terminal_read",
        "mcp__custom",
    ] {
        invalid.push(json!({"steps":[{"id":"x","tool":tool,"args":{}}]}));
    }
    for v in invalid {
        assert_eq!(parse(v.clone())["ok"], false, "{v}")
    }
}

#[test]
fn preflight_limits_and_group_boundaries() {
    let reads: Vec<_> = (0..=STEPS).map(read).collect();
    assert_eq!(
        validate::parse(&json!({"steps":reads})).err(),
        Some("max_steps")
    );
    let writes:Vec<_>=(0..=WRITES).map(|i|json!({"id":format!("x{i}"),"tool":"momo_item","args":{"action":"add","title":"x"}})).collect();
    assert_eq!(
        validate::parse(&json!({"steps":writes})).err(),
        Some("max_writes")
    );
    let chain: Vec<_> = (0..DEPTH + 2)
        .map(|i| {
            let mut step = read(i);
            if i > 0 {
                step["when"] = json!({"at":format!("s{}/count",i-1),"eq":0})
            }
            step
        })
        .collect();
    assert_eq!(
        validate::parse(&json!({"steps":chain})).err(),
        Some("max_depth")
    );
    let deep = (0..DEPTH).fold(json!(1), |v, _| json!([v]));
    let invalid = |v: Value| {
        validate::parse(
            &json!({"steps":[{"id":"x","tool":"momo_session_open","args":{"message":v}}]}),
        )
        .err()
    };
    assert_eq!(invalid(deep), Some("max_depth"));
    assert_eq!(invalid(json!("가".repeat(INPUT / 3))), Some("max_input"));
    let plan = validate::parse(&json!({"steps":&reads[..STEPS]})).unwrap();
    assert_eq!(execute::wave(&plan.steps, 0), READS);
    for (tool, args) in [
        ("momo_item", json!({"action":"done","item":"#1"})),
        ("momo_compare", json!({})),
        ("momo_session_stop", json!({"session":"x"})),
    ] {
        let plan = validate::parse(
            &json!({"steps":[read(0),{"id":"mid","tool":tool,"args":args,"group":"g"},read(1)]}),
        )
        .unwrap();
        assert_eq!(execute::wave(&plan.steps, 0), 1);
        assert_eq!(execute::wave(&plan.steps[1..], 1), 1)
    }
}

#[test]
fn bounded_output_keeps_all_receipts_and_codes_in_utf8() {
    let plan = validate::parse(&json!({"steps":[read(0)],"select":["s0/ids"]})).unwrap();
    let mut ops: Vec<_> = (0..STEPS)
        .map(|i| Op {
            id: format!("s{i}"),
            status: OpStatus::Failed,
            data: None,
            code: Some("tool_failed"),
            write: false,
        })
        .collect();
    ops[0].data = Some(ControlData(json!({"ids":["💡".repeat(OUTPUT)]})));
    ops[0].status = OpStatus::Succeeded;
    ops[0].code = None;
    ops[1].write = true;
    ops[2].code = Some("item_blocked");
    ops[1].data = Some(ControlData(
        json!({"status":"committed_with_warning","merged":true,"sha":"a12bc34"}),
    ));
    ops[1].status = OpStatus::CommittedWithWarning;
    ops[1].code = Some("committed_with_warning");
    let out = finish(&plan, &ops, &ExecutionBudget::default(), None);
    assert!(out.is_error && out.text.len() <= OUTPUT);
    let result: Value = serde_json::from_str(&out.text).unwrap();
    assert_eq!(result["ops"].as_array().unwrap().len(), STEPS);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["status"], "partial");
    assert_eq!(result["retryable"], json!(["s2"]));
    assert_eq!(result["ops"][1]["sha"], "a12bc34");
    assert_eq!(result["completedWrites"], json!(["s1"]));
    assert_eq!(result["ops"][1]["code"], "committed_with_warning");
    let budget = ExecutionBudget::default();
    assert!(budget.bytes(4 * 1024 * 1024).is_ok());
    assert_eq!(budget.bytes(1), Err("max_data"));
    assert_eq!(budget.ops(10001), Err("max_operations"));
    for _ in 0..24 {
        budget.call(false).unwrap()
    }
    assert_eq!(budget.call(false), Err("max_calls"));
}

fn host(
    files: Files,
) -> (
    AgentControl,
    tokio::io::Lines<tokio::io::BufReader<tokio::io::DuplexStream>>,
) {
    let (port, lines) = port_for(json!({"enabled":true,"tabs":[
        {"tabId":"a","title":"A","sessionPath":"a.jsonl","status":"ready"},
        {"tabId":"b","title":"B","sessionPath":"b.jsonl","status":"ready"}],
        "outsideCallers":{"outside:x":{"tabId":"outside:x","title":"X","status":"ready"}},"outsideWindow":"w",
        "windowOf":{"a":"w","b":"w"}}));
    (
        AgentControl::new(
            port,
            Caps::default(),
            &files,
            Tuning::default(),
            system_clock(),
        )
        .unwrap(),
        lines,
    )
}

#[tokio::test(start_paused = true)]
async fn one_plan_per_tab_and_no_late_write_after_timeout() {
    let (control, mut lines) = host(Files::default());
    let plan = json!({"steps":[{"id":"open","tool":"momo_session_open","args":{"message":"never"}}],"timeout_ms":100});
    for (id, call) in [
        ("outside:x", Some(parent("x"))),
        ("a", None),
        (
            "a",
            Some(CallId {
                local_session: Some("b.jsonl".into()),
                ..parent("bad")
            }),
        ),
    ] {
        assert!(
            control
                .run(id, "momo_ptc", plan.clone(), call)
                .await
                .is_error
        );
    }
    let first = tokio::spawn({
        let ctl = control.clone();
        let p = plan.clone();
        async move { ctl.run("a", "momo_ptc", p, Some(parent("first"))).await }
    });
    let ask: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(ask["data"]["method"], "state");
    let busy = control
        .run("a", "momo_ptc", plan, Some(parent("second")))
        .await;
    assert!(busy.is_error && busy.text.contains("busy"));
    tokio::time::advance(std::time::Duration::from_millis(101)).await;
    let timed = first.await.unwrap();
    assert!(timed.is_error && timed.text.contains("timeout"));
    crate::ports::apply_answer(
        control.host.port(),
        ask["data"]["ask"].as_u64().unwrap(),
        Ok("null"),
    );
    assert!(control.mem().ptc_running.is_empty());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line())
            .await
            .is_err()
    );
    control.host.port().close();
}

#[tokio::test]
async fn lost_reply_replays_across_restart_and_rejects_changed_args() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent-control-calls.json");
    let plan = json!({"request_id":"receipt","steps":[{"id":"stop","tool":"momo_session_stop","args":{"session":"b"}}]});
    let mut answer = None;
    for i in 0..2 {
        let (control, lines) = host(Files {
            calls: Some(JournalFile {
                file: Some(file.clone()),
            }),
            ..Files::default()
        });
        let asked = play_main(Arc::clone(control.host.port()), lines, |method, args| {
            Ok(match method {
                "args.parse" => json!({"ok":true,"args":args["args"]}),
                "confirm" => json!(true),
                "command" => json!({"success":true,"data":{"person":true}}),
                _ => Value::Null,
            })
        });
        let out = control
            .run(
                "a",
                "momo_ptc",
                plan.clone(),
                Some(parent(&format!("call{i}"))),
            )
            .await;
        assert!(!out.is_error, "{}", out.text);
        if let Some(previous) = answer.replace(out.clone()) {
            assert_eq!(out, previous);
            assert!(!asked.relock().iter().any(|(m, _)| m == "args.parse"));
            let mut changed = plan.clone();
            changed["steps"][0]["args"]["close"] = json!(true);
            let mismatch = control
                .run("a", "momo_ptc", changed, Some(parent("another")))
                .await;
            assert!(mismatch.is_error && mismatch.text.contains("fingerprint_mismatch"));
        }
        control.host.port().close();
    }
    let id = |s| Identity::new(None, s, "other", Some("pending"), json!({}));
    Journal::new(Some(&file))
        .begin(&id("a"), 0., false, true)
        .unwrap();
    let mut fresh = Journal::new(Some(&file));
    assert_eq!(
        fresh.begin(&id("a"), 0., false, true).err(),
        Some("unknown")
    );
    assert!(fresh.begin(&id("b"), 0., false, true).unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn an_admitted_abort_is_unknown_at_expiry_and_cannot_continue_to_delete() {
    let (control, mut lines) = host(Files::default());
    crate::ports::apply_state(
        control.host.port(),
        1,
        &json!({
            "enabled":true,"fullEnabled":true,"manageEnabled":true,"tabs":[
                {"tabId":"a","title":"A","sessionPath":"a.jsonl","status":"ready"},
                {"tabId":"b","title":"B","sessionPath":"b.jsonl","status":"running","busy":true}],
            "windowOf":{"a":"w","b":"w"}
        })
        .to_string(),
    )
    .unwrap();
    let task =
        tokio::spawn({
            let ctl = control.clone();
            async move {
                ctl.run("a","momo_ptc",json!({"timeout_ms":100,"steps":[
            {"id":"end","tool":"momo_session_stop","args":{"session":"b","delete":true}},
            {"id":"next","tool":"momo_session_open","args":{}}
        ]}),Some(parent("timed"))).await
            }
        });
    let ask = loop {
        let event: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        let data = &event["data"];
        let Some(ask) = data["ask"].as_u64() else {
            continue;
        };
        let reply = match data["method"].as_str().unwrap() {
            "state" => Value::Null,
            "args.parse" => json!({"ok":true,"args":data["args"]["args"]}),
            "command" if data["args"]["command"]["type"] == "abort" => break ask,
            _ => panic!("unexpected ask: {data}"),
        };
        crate::ports::apply_answer(control.host.port(), ask, Ok(&reply.to_string()));
    };
    tokio::time::advance(std::time::Duration::from_millis(101)).await;
    let out = task.await.unwrap();
    let result: Value = serde_json::from_str(&out.text).unwrap();
    assert!(out.is_error);
    assert_eq!(result["ops"][0]["status"], "unknown", "{result}");
    assert!(control.mem().ptc_running.contains("a"));
    crate::ports::apply_answer(control.host.port(), ask, Ok(r#"{"success":true}"#));
    tokio::task::yield_now().await;
    assert!(control.mem().ptc_running.is_empty());
    assert!(control.mem().closing.is_empty());
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line())
            .await
            .is_err()
    );
    control.host.port().close();
}

#[test]
fn a_queued_open_is_not_a_completed_write_and_an_empty_selection_returns_no_data() {
    let plan = validate::parse(
        &json!({"steps":[{"id":"launch","tool":"momo_session_open","args":{}}],"select":[]}),
    )
    .unwrap();
    let op = Op::from_child(
        &plan.steps[0],
        ExecutionOutcome {
            public: ToolOutcome {
                text: "ignored".into(),
                is_error: false,
            },
            status: OpStatus::Queued,
            data: Some(ControlData(json!({"queued":true}))),
        },
    );
    let out = finish(&plan, &[op], &ExecutionBudget::default(), None);
    let result: Value = serde_json::from_str(&out.text).unwrap();
    assert!(!out.is_error);
    assert_eq!(result["ops"][0]["status"], "queued");
    assert_eq!(result["completedWrites"], json!([]));
    assert_eq!(result["selected"], json!({}));
}

#[test]
fn a_partial_receipt_keeps_only_the_safe_step_as_a_retry_candidate() {
    let input = json!({
        "steps":[
            {"id":"land","tool":"momo_merge","args":{"session":"a"}},
            {"id":"next","tool":"momo_session_open","args":{"item":"#2"}},
            {"id":"dependent","tool":"momo_sessions","args":{"query":{"$from":"next/status"}}}
        ],
        "select":["land/sha","next/status","next/session"]
    });
    assert!(super::super::text::mutates(super::super::Tool::Ptc, &input));
    let plan = validate::parse(&input).unwrap();
    let child = |i: usize, status: OpStatus, data| {
        Op::from_child(
            &plan.steps[i],
            ExecutionOutcome {
                public: ToolOutcome {
                    text: "never parsed".into(),
                    is_error: status == OpStatus::Failed,
                },
                status,
                data,
            },
        )
    };
    let success = child(
        0,
        OpStatus::Succeeded,
        Some(ControlData(
            json!({"status":"merged","merged":true,"sha":"a12bc34"}),
        )),
    );
    let mut failed = child(1, OpStatus::Failed, None);
    failed.code = Some("item_blocked");
    let mut ops = vec![success, failed];
    let budget = ExecutionBudget::default();
    let code = evaluate::arguments(&plan.steps[2], &ops, &budget).unwrap_err();
    assert_eq!(code, "dependency");
    ops.push(Op::stopped(&plan.steps[2], code));
    let out = finish(&plan, &ops, &budget, None);
    assert!(out.is_error);
    let result: Value = serde_json::from_str(&out.text).unwrap();
    assert_eq!(
        result,
        json!({
            "status":"partial","selected":{"land/sha":"a12bc34","next/status":"failed","next/session":null},
            "ops":[
                {"id":"land","status":"succeeded","effect":"merged","sha":"a12bc34"},
                {"id":"next","status":"failed","code":"item_blocked","effect":"none"},
                {"id":"dependent","status":"skipped","code":"dependency"}
            ],"completedWrites":["land"],"retryable":["next"],"truncated":false
        })
    );
    let failed = finish(&plan, &ops[1..], &budget, None);
    assert_eq!(
        serde_json::from_str::<Value>(&failed.text).unwrap()["status"],
        "failed"
    );
}

#[test]
fn child_fingerprints_are_canonical_durable_and_include_the_tool() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("calls.json");
    let id = Identity::new(None, "s", "parent", Some("request"), json!({"steps":[]}));
    let mut journal = Journal::new(Some(&file));
    journal.begin(&id, 0., false, true).unwrap();
    let args = json!({"session":"private-target","close":true});
    journal
        .step(&id, "child", "momo_session_stop", &args, true)
        .unwrap();
    let mut journal = Journal::new(Some(&file));
    let reordered = json!({"close":true,"session":"private-target"});
    assert_eq!(
        journal.step(&id, "child", "momo_session_stop", &reordered, true),
        Err("unknown")
    );
    assert_eq!(
        journal.step(&id, "child", "momo_merge", &args, true),
        Err("fingerprint_mismatch")
    );
    assert_eq!(
        journal.step(
            &id,
            "child",
            "momo_session_stop",
            &json!({"session":"b"}),
            true
        ),
        Err("fingerprint_mismatch")
    );
    assert!(
        !std::fs::read_to_string(file.with_file_name("agent-ptc.json"))
            .unwrap()
            .contains("private-target")
    );
}
