use serde_json::json;

use super::*;
use crate::ipc::IpcContext;

type Told = Arc<Mutex<Vec<(&'static str, Value)>>>;

fn temp(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("momo-core-ssh-tools-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// Tools in `root/user` whose ssh is not there (every run ends at once as `spawn … ENOENT`), whose wanted local port
/// is always free, and whose broadcasts are kept.
fn tools_in(root: &std::path::Path) -> (Arc<SshTools>, Told) {
    let told: Told = Arc::default();
    let kept = Arc::clone(&told);
    let user_data = root.join("user");
    let how = How {
        ssh: root.join("no-such-ssh").to_string_lossy().into_owned(),
        ssh_add: root.join("no-such-ssh-add").to_string_lossy().into_owned(),
        ssh_keygen: root
            .join("no-such-ssh-keygen")
            .to_string_lossy()
            .into_owned(),
        env: BTreeMap::new(),
        home: root.join("home").to_string_lossy().into_owned(),
        dir: user_data.join("ssh").to_string_lossy().into_owned(),
        timeout_ms: 10_000,
    };
    let mut tools = SshTools::new(
        user_data,
        BTreeMap::new(),
        Some(how),
        None,
        Arc::new(move |channel: &'static str, value: Value| {
            kept.relock().push((channel, value));
        }),
    );
    tools.free = Ok;
    (Arc::new(tools), told)
}

fn target() -> Value {
    json!({ "name": "box", "host": "box.example" })
}

fn failure(kind: &'static str, message: &str) -> Failure {
    Failure {
        kind,
        message: message.to_owned(),
    }
}

fn runtime() -> ForwardRuntime {
    let forward = Forward {
        id: "f".to_owned(),
        server: "box".to_owned(),
        target: serde_json::from_value(target()).unwrap(),
        local_port: Number::from(8080),
        remote_port: Number::from(80),
        status: Status::Up,
    };
    ForwardRuntime::new(forward, true)
}

/// The last state told to the windows.
fn last_state(told: &Told) -> Value {
    told.relock()
        .iter()
        .rev()
        .find(|(channel, _)| *channel == SSH_TOOLS_STATE)
        .map(|(_, state)| state.clone())
        .unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{what} did not happen within 5 s");
}

#[test]
fn reads_a_request_as_main_s_schema_did() {
    let accepted = [
        json!({ "action": "state" }),
        json!({ "action": "watch", "target": target(), "on": false }),
        json!({ "action": "forward", "target": target(), "remotePort": 80 }),
        json!({ "action": "forward", "target": target(), "remotePort": 80, "localPort": 8080, "extra": 1 }),
        json!({ "action": "stop", "id": "x" }),
        json!({ "action": "remove", "id": "x" }),
        json!({ "action": "reconnect", "id": "x" }),
        json!({ "action": "setGrace", "ms": 60_000 }),
        json!({ "action": "setGrace", "ms": 6e4 }),
        json!({ "action": "setGrace", "ms": 604_800_000 }),
        json!({ "action": "forgetHostKey", "target": { "name": "b", "host": "h", "port": 22, "username": "u", "keyPath": "k" } }),
        json!({ "action": "answer", "id": "p", "value": null }),
        json!({ "action": "answer", "id": "p", "value": "yes" }),
        json!({ "action": "createKey" }),
        json!({ "action": "loadKeys" }),
    ];
    for request in accepted {
        assert!(parse(&request).is_ok(), "{request}");
    }
    let refused = [
        Value::Null,
        json!([]),
        json!({}),
        json!({ "action": "nope" }),
        json!({ "action": "watch", "target": target() }),
        json!({ "action": "watch", "target": ["box", "box.example"], "on": true }),
        json!({ "action": "watch", "target": { "name": "box" }, "on": true }),
        json!({ "action": "forward", "target": target(), "remotePort": "80" }),
        json!({ "action": "forward", "target": target(), "remotePort": 80, "localPort": null }),
        json!({ "action": "forward", "target": { "name": "b", "host": "h", "port": null }, "remotePort": 80 }),
        json!({ "action": "stop", "id": 5 }),
        json!({ "action": "setGrace", "ms": 59_999 }),
        json!({ "action": "setGrace", "ms": 60_000.5 }),
        json!({ "action": "setGrace", "ms": 604_800_001 }),
        json!({ "action": "answer", "id": "p" }),
        json!({ "action": "answer", "id": 5, "value": "x" }),
        json!({ "action": "answer", "id": "p", "value": "x".repeat(4001) }),
    ];
    for request in refused {
        let fault = parse(&request).err().unwrap();
        assert_eq!(fault.message, "Invalid SSH tools request", "{request}");
    }
}

#[test]
fn a_dropped_forward_retries_on_the_ladder_and_its_last_step_repeats() {
    let mut forward = runtime();
    let dropped = failure("dropped", "Connection closed");
    let mut now = 1_000_000;
    for (attempt, delay) in [2_000, 5_000, 10_000, 30_000, 60_000, 60_000, 60_000]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            forward.dropped(&dropped, now, GRACE_DEFAULT_MS),
            Next::Retry(delay)
        );
        assert_eq!(
            forward.forward.status,
            Status::Retrying {
                at: now + delay,
                attempt: attempt as u32 + 1,
                error: "Connection closed".to_owned(),
            }
        );
        assert!(forward.active);
        now += delay;
    }
    // The grace clock runs from the first drop.
    assert_eq!(forward.dropped_at, Some(1_000_000));
}

#[test]
fn a_forward_stops_once_the_grace_time_ran_out_and_at_once_for_a_refusal_or_a_changed_key() {
    let dropped = failure("dropped", "Connection closed");
    let mut forward = runtime();
    assert_eq!(forward.dropped(&dropped, 0, 60_000), Next::Retry(2_000));
    assert_eq!(
        forward.dropped(&dropped, 59_999, 60_000),
        Next::Retry(5_000)
    );
    assert_eq!(forward.dropped(&dropped, 60_000, 60_000), Next::Stopped);
    assert!(!forward.active);
    assert_eq!(
        forward.forward.status,
        Status::Stopped {
            error: Some("Connection closed".to_owned())
        }
    );

    let mut forward = runtime();
    let refused = failure("refused", "me@box: Permission denied (publickey).");
    assert_eq!(forward.dropped(&refused, 0, GRACE_MAX_MS), Next::Stopped);
    assert_eq!(
        forward.forward.status,
        Status::Stopped {
            error: Some(refused.message.clone())
        }
    );
    assert!(!forward.active);

    let mut forward = runtime();
    let changed = failure("hostKeyChanged", "The fingerprint for the ED25519 key …");
    assert_eq!(forward.dropped(&changed, 0, GRACE_MAX_MS), Next::Stopped);
    assert_eq!(
        forward.forward.status,
        Status::HostKeyChanged {
            detail: changed.message.clone()
        }
    );
    assert!(!forward.active);
}

#[tokio::test]
async fn asks_again_for_the_port_its_own_closed_ssh_may_still_hold() {
    let asked = std::cell::Cell::new(0);
    // The port reads taken twice (the closed ssh's listener not yet freed), then free.
    let plan = || {
        asked.set(asked.get() + 1);
        Ok(if asked.get() <= 2 { 9001 } else { 9000 })
    };
    let free = ask_free(9000.0, OWN_PORT_RELEASE_ASKS, plan, || false).await;
    assert_eq!(free.unwrap(), Some(true));
    assert_eq!(asked.get(), 3);
    // Without an own ssh before it, a taken port is someone else's at once.
    asked.set(0);
    let free = ask_free(9000.0, 0, plan, || false).await;
    assert_eq!(free.unwrap(), Some(false));
    assert_eq!(asked.get(), 1);
    // A halt while it asks ends the asking.
    asked.set(0);
    let free = ask_free(9000.0, OWN_PORT_RELEASE_ASKS, plan, || asked.get() >= 1).await;
    assert_eq!(free.unwrap(), None);
    // The plan's refusal fails the connect.
    let refused = ask_free(9000.0, 0, || Err(refused("Invalid host")), || false).await;
    assert_eq!(refused.unwrap_err().message, "Invalid host");
}

#[tokio::test]
async fn a_forward_stopped_before_its_connect_ran_starts_nothing() {
    let root = temp("stale");
    let (tools, told) = tools_in(&root);
    let request =
        json!({ "action": "forward", "target": target(), "remotePort": 80, "localPort": 18080 });
    let state = tools.command(request.clone()).await.unwrap();
    assert_eq!(
        state["forwards"][0]["status"],
        json!({ "kind": "connecting" })
    );
    let id = state["forwards"][0]["id"].as_str().unwrap().to_owned();
    // The stop is taken before the connect's task runs (one thread): its generation is stale from the start.
    let state = tools
        .command(json!({ "action": "stop", "id": id }))
        .await
        .unwrap();
    assert_eq!(
        state["forwards"][0]["status"],
        json!({ "kind": "stopped", "error": null })
    );
    tokio::time::sleep(Duration::from_millis(300)).await;
    {
        let mut state = tools.state.relock();
        let runtime = state.forward(&id).unwrap();
        assert!(
            runtime.child.is_none() && runtime.exits.is_empty() && runtime.connecting.is_none()
        );
        assert_eq!(runtime.forward.status, Status::Stopped { error: None });
    }
    // No ssh started: none ended as `spawn … ENOENT`.
    assert!(
        told.relock()
            .iter()
            .all(|(_, told)| !told.to_string().contains("ENOENT"))
    );
    tools.dispose();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn the_end_of_a_run_that_is_no_longer_the_forward_s_changes_nothing() {
    let runtime_with_child = |child: u64| {
        let mut runtime = runtime();
        runtime.child = Some(Run {
            id: child,
            stop: Arc::new(Notify::new()),
            gone: watch::channel(false).1,
        });
        runtime.exits = vec![
            (1, watch::channel(false).1),
            (child, watch::channel(false).1),
        ];
        runtime
    };
    {
        let root = temp("old-run");
        let (tools, told) = tools_in(&root);
        tools.state.relock().forwards.push(runtime_with_child(2));
        // Run 1 was halted before run 2 started: its end only frees its hold on the port.
        tools.forward_exited("f", 1, &failure("dropped", "gone"));
        {
            let mut state = tools.state.relock();
            let runtime = state.forward("f").unwrap();
            assert_eq!(runtime.child.as_ref().map(|child| child.id), Some(2));
            assert_eq!(runtime.exits.len(), 1);
            assert_eq!(runtime.forward.status, Status::Up);
            runtime.active = false;
        }
        // The forward was stopped: its run's end is no drop to retry.
        tools.forward_exited("f", 2, &failure("dropped", "gone"));
        let mut state = tools.state.relock();
        let runtime = state.forward("f").unwrap();
        assert!(runtime.child.is_none() && runtime.exits.is_empty() && runtime.timer.is_none());
        assert!(told.relock().is_empty());
        drop(state);
        tools.dispose();
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[tokio::test]
async fn saves_the_forwards_as_main_did_and_retries_a_run_that_could_not_start() {
    let root = temp("save");
    let (tools, told) = tools_in(&root);
    let request =
        json!({ "action": "forward", "target": target(), "remotePort": 80, "localPort": 18080 });
    let state = tools.command(request.clone()).await.unwrap();
    let id = state["forwards"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(id.len(), 16);
    tools
        .command(json!({ "action": "setGrace", "ms": 120_000 }))
        .await
        .unwrap();
    let file = root.join("user").join("ssh-forwards.json");
    let row = json!({
        "id": id, "server": "box", "target": target(), "localPort": 18080, "remotePort": 80, "active": true,
    });
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.starts_with("{\n\t\"graceMs\": 120000,\n\t\"forwards\": [\n\t\t{\n\t\t\t\"id\": "),
        "{text}"
    );
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved, json!({ "graceMs": 120_000, "forwards": [row] }));

    // The missing ssh ends as a dropped connection: retried after the first step of the ladder.
    let missing = root.join("no-such-ssh").to_string_lossy().into_owned();
    until("the retry", || {
        last_state(&told)["forwards"][0]["status"]["kind"] == "retrying"
    })
    .await;
    let status = last_state(&told)["forwards"][0]["status"].clone();
    assert_eq!(status["attempt"], 1);
    assert_eq!(status["error"], format!("spawn {missing} ENOENT"));
    let at = status["at"].as_u64().unwrap();
    assert!(
        at > momo_base::clock::wall_ms() && at <= momo_base::clock::wall_ms() + 2_000,
        "{status}"
    );
    // A wake goes at once with a fresh budget.
    let told_before = told.relock().len();
    tools.wake();
    until("the next retry", || {
        told.relock().len() > told_before + 1
            && last_state(&told)["forwards"][0]["status"]["kind"] == "retrying"
    })
    .await;
    assert_eq!(last_state(&told)["forwards"][0]["status"]["attempt"], 1);
    // A remove saves the list without it.
    tools
        .command(json!({ "action": "remove", "id": id }))
        .await
        .unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved, json!({ "graceMs": 120_000, "forwards": [] }));
    tools.dispose();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_failed_read_is_tried_again_and_nothing_is_saved_over_the_file_meanwhile() {
    let root = temp("load");
    let (tools, _told) = tools_in(&root);
    let file = root.join("user").join("ssh-forwards.json");
    // A folder where the file belongs: reading it fails (not a missing file, not a corrupt one).
    std::fs::create_dir_all(&file).unwrap();
    let grace = json!({ "action": "setGrace", "ms": 60_000 });
    assert!(tools.ensure_loaded().await.is_err());
    assert!(tools.command(grace.clone()).await.is_err());
    assert!(file.is_dir());
    std::fs::remove_dir(&file).unwrap();
    let row = json!({
        "id": "kept", "server": "box", "target": target(), "localPort": 7000, "remotePort": 8000, "active": false,
    });
    std::fs::write(
        &file,
        json!({ "graceMs": 180_000, "forwards": [row] }).to_string(),
    )
    .unwrap();
    let state = tools.command(grace.clone()).await.unwrap();
    assert_eq!(state["graceMs"], 60_000);
    assert_eq!(
        state["forwards"][0]["status"],
        json!({ "kind": "stopped", "error": null })
    );
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved, json!({ "graceMs": 60_000, "forwards": [row] }));
    assert_eq!(
        tools
            .command(json!({ "action": "stop", "id": "none" }))
            .await
            .err()
            .unwrap()
            .message,
        "Unknown forward"
    );
    tools.dispose();
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn the_page_s_channels_answer_from_the_running_tools() {
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let ctx = || IpcContext {
        caller: crate::ipc::Caller {
            key: "w1".into(),
            window: Some(1),
            conn_id: None,
            device_id: None,
            schedule_reservation_id: None,
            native_window: None,
        },
        user_data: None,
    };
    close();
    let unavailable = super::super::ipc_command(ctx(), vec![json!({ "action": "state" })])
        .await
        .err()
        .unwrap();
    assert_eq!(unavailable.code, "ssh_tools_unavailable");
    assert_eq!(
        super::super::ipc_prompts(ctx(), vec![]).await.unwrap(),
        Some(json!([]))
    );

    let root = temp("ipc");
    let (tools, _told) = tools_in(&root);
    *OPEN.relock() = Some(Arc::clone(&tools));
    let state = super::super::ipc_command(ctx(), vec![json!({ "action": "state" })])
        .await
        .unwrap();
    assert_eq!(
        state,
        Some(json!({ "forwards": [], "watches": [], "graceMs": GRACE_DEFAULT_MS }))
    );
    let refused = super::super::ipc_command(ctx(), vec![])
        .await
        .err()
        .unwrap();
    assert_eq!(refused.message, "Invalid SSH tools request");
    tools.askpass().unwrap();
    assert_eq!(
        super::super::ipc_prompts(ctx(), vec![]).await.unwrap(),
        Some(json!([]))
    );
    close();
    assert!(current().is_none());
    assert_eq!(
        tools.askpass().err().unwrap().code,
        "ssh_closed",
        "a closed tools starts nothing"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_change_the_state_in_the_order_they_were_made() {
    let root = temp("order");
    let (tools, _told) = tools_in(&root);
    // Made in order, run in the reverse one: the newest grace is the one kept and saved.
    let made: Vec<_> = [60_000, 120_000, 180_000, 240_000, 300_000]
        .into_iter()
        .map(|ms| tools.command(json!({ "action": "setGrace", "ms": ms })))
        .collect();
    let running: Vec<_> = made.into_iter().rev().map(tokio::spawn).collect();
    for run in running {
        run.await.unwrap().unwrap();
    }
    assert_eq!(tools.state.relock().grace_ms, 300_000);
    let file = root.join("user").join("ssh-forwards.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved, json!({ "graceMs": 300_000, "forwards": [] }));
    // A request that was made and never run holds up none after it.
    drop(tools.command(json!({ "action": "setGrace", "ms": 60_000 })));
    tools
        .command(json!({ "action": "setGrace", "ms": 120_000 }))
        .await
        .unwrap();
    assert_eq!(tools.state.relock().grace_ms, 120_000);
    tools.dispose();
    let _ = std::fs::remove_dir_all(&root);
}
