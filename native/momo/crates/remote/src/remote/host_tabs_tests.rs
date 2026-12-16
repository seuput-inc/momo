//! The host's tab events on a link (was `host-services.test.ts`' cases "tab events past the link's frame cap", "an
//! Autopilot status on the link" and the `commandsUpdate` repeat), and the read chains' keys.

use serde_json::{Map, Value, json};
use tokio::time::{Duration, Instant};

use super::super::codec::MAX_FRAME_BYTES;
use super::super::events::decoder::Decoder;
use super::super::events::delta::ReadDecoder;
use super::*;

/// A link whose device's hello asked for `slim`.
fn link(slim: Value) -> HostTabs {
    let mut tabs = HostTabs::default();
    tabs.command(TabCommand::Slim(slim), Instant::now(), &mut |_| {
        panic!("the hello sends nothing")
    });
    tabs
}

fn slim_progress(autopilot: bool) -> Value {
    json!({"events": true, "progress": true, "autopilot": autopilot})
}

fn event(tab: u64, name: &str, arg: Option<&Value>) -> TabCommand {
    TabCommand::Event {
        tab,
        rtab: "t1".into(),
        event: Event::new(name.into(), arg.cloned()),
    }
}

/// Runs `command` at `now`; the frames it sent, parsed.
fn run(tabs: &mut HostTabs, command: TabCommand, now: Instant) -> Vec<Value> {
    let mut sent = Vec::new();
    tabs.command(command, now, &mut |json| sent.push(json));
    sent.iter()
        .map(|json| serde_json::from_slice(json).unwrap())
        .collect()
}

/// The tab events' `{name, arg}` of `frames`.
fn tab_events(frames: &[Value]) -> Vec<(String, Option<Value>)> {
    frames
        .iter()
        .map(|frame| {
            assert_eq!(frame["t"], "evt");
            assert_eq!(frame["event"], "tab.event");
            assert_eq!(frame["data"]["rtab"], "t1");
            let name = frame["data"]["name"].as_str().unwrap().to_owned();
            (name, frame["data"].get("arg").cloned())
        })
        .collect()
}

fn progress_frame(id: &str, step: u64, bytes: usize) -> Value {
    json!({
        "type": "subagent_progress",
        "payload": {
            "index": 0,
            "agent": "explore",
            "agentSource": "bundled",
            "task": "task",
            "progress": {
                "index": 0,
                "id": id,
                "agent": "explore",
                "agentSource": "bundled",
                "status": "running",
                "task": "task",
                "recentTools": [],
                "recentOutput": [step.to_string().repeat(bytes)],
                "toolCount": step,
                "requests": step,
                "tokens": step,
                "cost": 0,
                "durationMs": step,
            },
        },
    })
}

/// What the device's tab delivers for the `subagentFrame` tab events of `frames`, in order.
fn delivered(frames: &[Value]) -> Vec<Value> {
    let mut decoder = Decoder::new();
    let mut out = Vec::new();
    for (name, arg) in tab_events(frames) {
        if name != "subagentFrame" {
            continue;
        }
        for frame in arg.unwrap().as_array().unwrap() {
            if let Some(decoded) = decoder.subagent_frame(frame) {
                out.push(decoded.into_owned());
            }
        }
    }
    out
}

#[test]
fn sends_whole_tab_events_in_the_envelope_main_sent_to_a_device_that_reads_no_slim_ones() {
    let mut tabs = link(json!({"events": false}));
    let now = Instant::now();
    let batch = json!([{"type": "agent_start"}]);
    let mut sent = Vec::new();
    tabs.command(event(1, "events", Some(&batch)), now, &mut |json| {
        sent.push(json)
    });
    tabs.command(event(1, "viewEnded", None), now, &mut |json| {
        sent.push(json)
    });
    tabs.command(event(1, "cutOff", Some(&Value::Null)), now, &mut |json| {
        sent.push(json)
    });
    let text: Vec<String> = sent
        .into_iter()
        .map(|json| String::from_utf8(json).unwrap())
        .collect();
    assert_eq!(
        text,
        [
            r#"{"t":"evt","event":"tab.event","data":{"rtab":"t1","name":"events","arg":[{"type":"agent_start"}]}}"#,
            r#"{"t":"evt","event":"tab.event","data":{"rtab":"t1","name":"viewEnded"}}"#,
            r#"{"t":"evt","event":"tab.event","data":{"rtab":"t1","name":"cutOff","arg":null}}"#,
        ]
    );
}

#[test]
fn a2ui_input_survives_the_paired_tab_event_and_a_fresh_transcript_read() {
    let call = json!({"role":"assistant","timestamp":2,"content":[{
        "type":"toolCall","id":"acp-1","name":"MCP Tool momo_a2ui",
        "arguments":{"messages":[{"version":"1.0","createSurface":{
            "surfaceId":"v0142_status_board","components":[{"id":"root","component":"Text","text":"green".repeat(1024)}]
        }}]}
    }]});
    let result = json!({"role":"toolResult","toolCallId":"acp-1","isError":false,"timestamp":3,
        "content":[{"type":"text","text":"Shown to the person: v0142_status_board. It needs no answer."}]});
    let batch = json!([{"type":"message_end","message":call},{"type":"message_end","message":result},
        {"type":"agent_end","messages":[call,result]}]);
    let slim = slim_reads(&[("listReads", true)]);
    let mut tabs = link(Value::Object(slim.clone()));
    let sent = run(
        &mut tabs,
        event(903, "events", Some(&batch)),
        Instant::now(),
    );
    let mut decoder = Decoder::new();
    let events: Vec<_> = tab_events(&sent)
        .into_iter()
        .flat_map(|(name, arg)| {
            assert_eq!(name, "events");
            decoder
                .events(arg.unwrap().as_array().unwrap())
                .into_owned()
        })
        .collect();
    assert_eq!(events[0]["message"], call);
    assert_eq!(events[2]["messages"][0], call);
    let read = json!({"type":"get_transcript_page","fromEnd":true,"limit":200});
    let page =
        json!({"version":"agent-v2","totalMessages":2,"startIndex":0,"messages":[call,result]});
    let whole = encode_read(903, &slim, &read, Some(&page), true).unwrap();
    assert_eq!(ReadDecoder::default().decode(&whole), Some(page));
    forget_reads(903);
}

#[test]
fn sends_an_autopilot_status_as_a_delta_after_the_first_to_a_device_that_asked_which_rebuilds_both()
{
    let status = |cycles: usize| {
        let cycles: Vec<Value> = (0..cycles)
            .map(|n| json!({"n": n, "summary": "요약 ".repeat(100)}))
            .collect();
        json!([{"type": "autopilot_update", "status": {"active": true, "state": "running", "cycles": cycles}}])
    };
    let now = Instant::now();
    let mut asked = link(slim_progress(true));
    let mut whole = link(slim_progress(false));
    let (mut slim_sent, mut whole_sent) = (Vec::new(), Vec::new());
    for cycles in [30, 31] {
        slim_sent.extend(run(
            &mut asked,
            event(1, "events", Some(&status(cycles))),
            now,
        ));
        whole_sent.extend(run(
            &mut whole,
            event(1, "events", Some(&status(cycles))),
            now,
        ));
    }
    let slim_batches: Vec<Value> = tab_events(&slim_sent)
        .into_iter()
        .map(|(_, arg)| arg.unwrap())
        .collect();
    assert!(slim_batches[1].to_string().len() < slim_batches[0].to_string().len() / 10);
    let mut decoder = Decoder::new();
    let rebuilt: Vec<Value> = slim_batches
        .iter()
        .map(|batch| Value::Array(decoder.events(batch.as_array().unwrap()).into_owned()))
        .collect();
    assert_eq!(rebuilt, [status(30), status(31)]);
    let whole_batches: Vec<Value> = tab_events(&whole_sent)
        .into_iter()
        .map(|(_, arg)| arg.unwrap())
        .collect();
    assert_eq!(whole_batches, [status(30), status(31)]);
}

#[test]
fn sends_a_flush_of_subagent_frames_past_the_frame_cap_as_several_tab_events_in_order_which_the_device_rebuilds()
 {
    let mut tabs = link(slim_progress(false));
    let now = Instant::now();
    let raw: Vec<Value> = (1..=12)
        .map(|step| progress_frame("sa-1", step, 2_000_000))
        .collect();
    for frame in &raw {
        assert!(run(&mut tabs, event(1, "subagentFrame", Some(frame)), now).is_empty());
    }
    let sent = run(&mut tabs, TabCommand::Flush { tab: 1 }, now);
    assert!(sent.len() > 1);
    assert_eq!(delivered(&sent), raw);
}

#[test]
fn starts_the_next_snapshot_of_a_subagent_over_whole_after_one_frame_was_too_large_to_send() {
    let mut tabs = link(slim_progress(false));
    let now = Instant::now();
    let huge = progress_frame("sa-1", 1, MAX_FRAME_BYTES + 1);
    let next = progress_frame("sa-1", 2, 1_000);
    let mut sent = Vec::new();
    for frame in [&huge, &next] {
        sent.extend(run(&mut tabs, event(1, "subagentFrame", Some(frame)), now));
        sent.extend(run(&mut tabs, TabCommand::Flush { tab: 1 }, now));
    }
    assert_eq!(delivered(&sent), [next]);
}

#[test]
fn holds_subagent_frames_for_one_batch_and_sends_them_before_any_other_tab_event() {
    let mut tabs = link(slim_progress(false));
    let start = Instant::now();
    let frame = progress_frame("sa-1", 1, 10);
    assert!(run(&mut tabs, event(1, "subagentFrame", Some(&frame)), start).is_empty());
    assert_eq!(tabs.deadline(), Some(start + BATCH_INTERVAL));
    let sent = run(
        &mut tabs,
        event(1, "status", Some(&json!({"status": "ready"}))),
        start,
    );
    let names: Vec<String> = tab_events(&sent)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["subagentFrame", "status"]);
    // The timer of the batch that left does nothing.
    let mut late = Vec::new();
    tabs.due(start + Duration::from_secs(1), &mut |json| late.push(json));
    assert!(late.is_empty());

    assert!(
        run(
            &mut tabs,
            event(1, "subagentFrame", Some(&progress_frame("sa-1", 2, 10))),
            start
        )
        .is_empty()
    );
    let mut early = Vec::new();
    tabs.due(
        start + BATCH_INTERVAL - Duration::from_millis(1),
        &mut |json| early.push(json),
    );
    assert!(early.is_empty());
    let mut due = Vec::new();
    tabs.due(start + BATCH_INTERVAL, &mut |json| due.push(json));
    assert_eq!(due.len(), 1);
    assert_eq!(tabs.deadline(), None);
}

#[test]
fn a_dropped_tab_sends_nothing_it_held_back_and_a_new_one_starts_its_snapshots_whole() {
    let mut tabs = link(slim_progress(false));
    let now = Instant::now();
    let first = progress_frame("sa-1", 1, 1_000);
    run(&mut tabs, event(1, "subagentFrame", Some(&first)), now);
    assert!(run(&mut tabs, TabCommand::Drop { tab: 1 }, now).is_empty());
    assert_eq!(tabs.deadline(), None);
    assert!(run(&mut tabs, TabCommand::Flush { tab: 1 }, now).is_empty());
    let next = progress_frame("sa-1", 2, 1_000);
    run(&mut tabs, event(2, "subagentFrame", Some(&next)), now);
    let sent = run(&mut tabs, TabCommand::Flush { tab: 2 }, now);
    assert_eq!(delivered(&sent), [next]);
}

#[test]
fn sends_a_commands_update_that_repeats_the_list_the_connection_last_got_no_further() {
    let list = |n: usize| -> Value {
        (0..n)
            .map(|i| json!({"name": format!("skill:{i}"), "source": "skill"}))
            .collect()
    };
    let now = Instant::now();
    let mut x = link(json!({"events": false}));
    let mut updates = 0;
    for n in [3, 3, 4] {
        updates += run(&mut x, event(1, "commandsUpdate", Some(&list(n))), now).len();
    }
    assert_eq!(updates, 2);
    // The device comes back on another connection: the list goes again.
    let mut y = link(json!({"events": false}));
    assert_eq!(
        run(&mut y, event(1, "commandsUpdate", Some(&list(4))), now).len(),
        1
    );
}

fn slim_reads(extra: &[(&str, bool)]) -> Map<String, Value> {
    let mut slim = Map::new();
    for key in ["events", "progress", "autopilot", "autopilotReads"] {
        slim.insert(key.into(), Value::Bool(true));
    }
    for (key, on) in extra {
        slim.insert((*key).into(), Value::Bool(*on));
    }
    slim
}

#[test]
fn keeps_a_tabs_read_chain_while_the_device_reads_the_same_way_and_starts_it_over_when_it_reads_another()
 {
    let status = |cycles: usize| json!({"active": true, "cycles": (0..cycles).collect::<Vec<_>>()});
    let command = json!({"type": "get_autopilot"});
    let slim = slim_reads(&[]);
    let mut decode = ReadDecoder::default();
    let first = encode_read(901, &slim, &command, Some(&status(30)), false).unwrap();
    assert!(first.get("status").is_some());
    let again = encode_read(901, &slim, &command, Some(&status(31)), false).unwrap();
    assert!(again.get("delta").is_some());
    assert_eq!(decode.decode(&first), Some(status(30)));
    assert_eq!(decode.decode(&again), Some(status(31)));
    let fresh = encode_read(901, &slim, &command, Some(&status(32)), true).unwrap();
    assert_eq!(fresh.get("status"), Some(&status(32)));
    let other = encode_read(
        901,
        &slim_reads(&[("rosterReads", true)]),
        &command,
        Some(&status(33)),
        false,
    );
    assert_eq!(other.unwrap().get("status"), Some(&status(33)));
    forget_reads(901);
    let after = encode_read(
        901,
        &slim_reads(&[("rosterReads", true)]),
        &command,
        Some(&status(34)),
        false,
    );
    assert_eq!(after.unwrap().get("status"), Some(&status(34)));
    forget_reads(901);
}

#[test]
fn leaves_an_answer_as_it_is_with_no_chain_no_capability_or_an_unchanged_tail() {
    let slim = slim_reads(&[("listReads", true)]);
    let tail = json!({"type": "get_transcript_page", "fromEnd": true, "limit": 200});
    assert_eq!(
        encode_read(
            902,
            &slim,
            &json!({"type": "prompt"}),
            Some(&json!({})),
            false
        ),
        None
    );
    assert_eq!(
        encode_read(
            902,
            &slim_reads(&[]),
            &tail,
            Some(&json!({"messages": []})),
            false
        ),
        None
    );
    assert_eq!(
        encode_read(902, &slim, &tail, Some(&json!({"unchanged": true})), false),
        None
    );
    assert!(encode_read(902, &slim, &tail, Some(&json!({"messages": []})), false).is_some());
    forget_reads(902);
}

#[test]
fn host_event_shares_the_argument_across_views_with_independent_slimmers() {
    use super::super::{forget_link, host_event, link, next_id, state};
    let ids = [next_id(), next_id()];
    let mut queues = ids.map(|id| {
        let (handle, queue) = link::channel();
        state().links.insert(id, handle);
        queue
    });
    let update = json!([{"type":"message_update","message":{"timestamp":7,"content":[{"type":"text","text":"hi"}]}}]);
    host_event(ids.map(|id| (id, 1, "t1")), "events", &update);
    for id in ids {
        forget_link(id);
    }
    let [a, b] = queues.each_mut().map(|queue| {
        let link::Command::HostTab(event) = queue.try_recv().unwrap() else {
            panic!()
        };
        event
    });
    let arg = |event: &TabCommand| match event {
        TabCommand::Queued(queue) => Arc::as_ptr(
            queue
                .relock()
                .items
                .front()
                .unwrap()
                .event
                .arg
                .as_ref()
                .unwrap(),
        ),
        _ => panic!(),
    };
    assert_eq!(arg(&a), arg(&b), "one immutable allocation for both links");
    let mut warm = link(slim_progress(false));
    let mut fresh = link(slim_progress(false));
    let now = Instant::now();
    run(&mut warm, event(1, "events", Some(&update)), now);
    assert!(
        run(&mut warm, a, now)[0]["data"]["arg"][0]["message"]
            .get("content")
            .is_none()
    );
    assert_eq!(run(&mut fresh, b, now)[0]["data"]["arg"], update);
}

#[test]
fn stalled_host_event_queue_bounds_stream_bytes_and_restarts_whole() {
    use super::super::{forget_link, host_event, link, next_id, state};
    let id = next_id();
    let (handle, mut queue) = link::channel();
    state().links.insert(id, handle);
    let update = json!([{"type":"message_update",
        "message":{"role":"assistant","timestamp":7,"content":[{"type":"text","text":"x".repeat(512 * 1024)}]},
        "assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"x"}}]);
    for _ in 0..40 {
        host_event([(id, 1, "t1")], "events", &update);
    }
    let controls = [
        ("resumeHandle", json!({"nativeId":"r"})),
        ("fileEditReport", json!({"dirtyTabId":"tab"})),
        ("openAsks", json!([{"id":"approve"}])),
        (
            "events",
            json!([{"type":"notice","source":"approval","message":"approve"}]),
        ),
        ("extensionUi", json!({"type":"ApprovalRequested"})),
        (
            "events",
            json!([{"type":"message_update"},{"type":"ApprovalRequested"},{"type":"agent_end","hostTurn":{"turn":1}}]),
        ),
        ("sessionSettled", json!({"ok":true})),
        ("viewEnded", Value::Null),
    ];
    let queued = queue.len();
    for (name, data) in &controls {
        host_event([(id, 1, "t1")], name, data);
    }
    forget_link(id);
    assert!(queued < 20, "queued {queued} half-MiB snapshots");
    let mut tabs = link(slim_progress(false));
    let mut sent = vec![];
    while let Ok(command) = queue.try_recv() {
        let link::Command::HostTab(event) = command else {
            panic!()
        };
        sent.extend(run(&mut tabs, event, Instant::now()));
    }
    let (stream, protected) = sent.split_at(sent.len() - controls.len());
    let last = &stream.last().unwrap()["data"]["arg"][0];
    assert_eq!(last["message"], update[0]["message"]);
    let text = stream
        .iter()
        .map(|frame| {
            frame["data"]["arg"][0]["assistantMessageEvent"]["delta"]
                .as_str()
                .unwrap()
        })
        .collect::<String>();
    assert_eq!(text, "x".repeat(40));
    for (frame, (name, data)) in protected.iter().zip(controls) {
        assert_eq!(frame["data"]["name"], name);
        assert_eq!(frame["data"]["arg"], data);
    }
}

#[test]
fn a_full_queue_resets_only_the_affected_tab_and_keeps_control_order() {
    use super::super::link::{Command, channel};
    let (handle, mut queue) = channel();
    let mut tabs = link(slim_progress(false));
    let now = Instant::now();
    let frame = progress_frame("worker", 1, 20);
    let update = json!([{"type":"message_update","message":{"timestamp":1,"content":[]}}]);
    for tab in [1, 2] {
        run(&mut tabs, event(tab, EVENTS, Some(&update)), now);
    }
    let large = json!([{"type":"tool_execution_update","toolCallId":"call","data":"x".repeat(STREAM_BYTES / 3)}]);
    for _ in 0..30 {
        handle.command(Command::HostTab(event(1, EVENTS, Some(&large))));
    }
    // Exactly two fit. Later failures share one reset until this tab can send again.
    assert_eq!(queue.len(), 3);
    let mut next = || match queue.try_recv().unwrap() {
        Command::HostTab(cmd) => cmd,
        _ => panic!(),
    };
    let first = next();
    let TabCommand::Queued(backlog) = &first else {
        panic!()
    };
    let held = backlog.clone();
    assert!(held.relock().bytes <= STREAM_BYTES);
    run(&mut tabs, first, now);
    run(&mut tabs, next(), now);
    assert_eq!(held.relock().bytes, 0);
    let reset = next();
    assert!(matches!(reset, TabCommand::Resnapshot { tab: 1, .. }));
    // A frame still held at the time of a gap precedes the reset.
    run(&mut tabs, event(1, SUBAGENT_FRAME, Some(&frame)), now);
    assert_eq!(delivered(&run(&mut tabs, reset, now)), [frame]);
    assert_eq!(
        run(&mut tabs, event(1, EVENTS, Some(&update)), now)[0]["data"]["arg"],
        update
    );
    assert!(
        run(&mut tabs, event(2, EVENTS, Some(&update)), now)[0]["data"]["arg"][0]["message"]
            .get("content")
            .is_none()
    );

    let approval =
        json!({"type":"subagent_event","payload":{"event":{"type":"ApprovalRequested"}}});
    handle.command(Command::HostTab(event(1, SUBAGENT_FRAME, Some(&approval))));
    handle.command(Command::HostTab(TabCommand::Flush { tab: 1 }));
    handle.command(Command::Send(b"response".to_vec()));
    handle.command(Command::HostTab(TabCommand::Drop { tab: 1 }));
    assert!(run(&mut tabs, next(), now).is_empty());
    assert_eq!(delivered(&run(&mut tabs, next(), now)), [approval]);
    assert!(matches!(queue.try_recv(), Ok(Command::Send(bytes)) if bytes == b"response"));
    assert!(matches!(
        queue.try_recv(),
        Ok(Command::HostTab(TabCommand::Drop { tab: 1 }))
    ));
}

#[test]
fn an_oversized_mixed_batch_keeps_approval_and_end_even_when_the_stream_cannot_fit() {
    use super::super::link::{Command, channel};
    let (handle, mut queue) = channel();
    let approval = json!({"type":"notice","source":"approval","message":"allow?"});
    let end = json!({"type":"agent_end","hostTurn":{"omp":"a","turn":5}});
    let batch = json!([approval, {"type":"message_update","message":{"content":["x".repeat(STREAM_BYTES)]}}, end]);
    handle.command(Command::HostTab(event(1, EVENTS, Some(&batch))));
    let Command::HostTab(cmd) = queue.try_recv().unwrap() else {
        panic!()
    };
    let mut tabs = link(slim_progress(false));
    let sent = run(&mut tabs, cmd, Instant::now());
    assert_eq!(sent[0]["data"]["arg"], json!([approval, end]));
    assert!(queue.is_empty());
}
