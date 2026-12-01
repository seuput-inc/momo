use super::*;

fn temp(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("momo-core-notebook-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_virtual_environment_in_the_folder_or_above_wins_over_the_path() {
    let root = temp("venv");
    let notebook = root.join("analysis/report.ipynb");
    std::fs::create_dir_all(notebook.parent().unwrap()).unwrap();
    let on_path = root.join("bin");
    std::fs::create_dir_all(&on_path).unwrap();
    let names = if cfg!(windows) {
        "python.exe"
    } else {
        "python3"
    };
    std::fs::write(on_path.join(names), "").unwrap();
    let path_env = on_path.to_string_lossy().into_owned();
    assert_eq!(
        find_python(&notebook, &root, &path_env),
        Some(on_path.join(names))
    );

    let venv = if cfg!(windows) {
        ".venv/Scripts/python.exe"
    } else {
        ".venv/bin/python"
    };
    std::fs::create_dir_all(root.join(venv).parent().unwrap()).unwrap();
    std::fs::write(root.join(venv), "").unwrap();
    assert_eq!(
        find_python(&notebook, &root, &path_env),
        Some(root.join(venv))
    );
    // A virtual environment above the tab's folder is not the notebook's.
    assert_eq!(
        find_python(&notebook, &root.join("analysis"), &path_env),
        Some(on_path.join(names))
    );
    assert_eq!(find_python(&notebook, &root.join("analysis"), ""), None);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn a_line_past_the_cap_is_skipped_to_its_end_and_said_so() {
    let input = b"{\"a\":1}\n0123456789012345678901234567890123456789\n{\"b\":2}\ntail".to_vec();
    let mut reader = BufReader::with_capacity(8, &input[..]);
    let mut line = Vec::new();
    assert_eq!(
        read_line(&mut reader, &mut line, 16).await.unwrap(),
        Some(true)
    );
    assert_eq!(line, b"{\"a\":1}\n");
    assert_eq!(
        read_line(&mut reader, &mut line, 16).await.unwrap(),
        Some(false)
    );
    assert!(line.is_empty());
    assert_eq!(
        read_line(&mut reader, &mut line, 16).await.unwrap(),
        Some(true)
    );
    assert_eq!(line, b"{\"b\":2}\n");
    assert_eq!(
        read_line(&mut reader, &mut line, 16).await.unwrap(),
        Some(true)
    );
    assert_eq!(line, b"tail");
    assert_eq!(read_line(&mut reader, &mut line, 16).await.unwrap(), None);
}

#[test]
fn ready_and_missing_set_the_state_and_outputs_wait_for_the_view() {
    let shared = Shared {
        inner: Mutex::new(Inner {
            state: State::Starting,
            python: "python3".into(),
            detail: None,
            frames: VecDeque::new(),
            next: 0,
            bytes: 0,
            lost: false,
            stderr: String::new(),
        }),
        changed: Notify::new(),
        kill: Notify::new(),
    };
    take_frame(&shared, br#"{"type":"ready"}"#, true);
    take_frame(
        &shared,
        br#"{"type":"stream","run":1,"content":{"text":"hi"}}"#,
        true,
    );
    take_frame(&shared, br#"{"type":"something-else"}"#, true);
    take_frame(&shared, b"not json", true);
    take_frame(&shared, b"", false);
    let inner = shared.inner.lock().unwrap();
    assert_eq!(inner.state, State::Ready);
    assert_eq!(inner.frames.len(), 1);
    assert_eq!(inner.next, 1);
    assert!(inner.lost);
}

/// A stand-in for Python: it ignores the bridge it is handed and speaks the bridge's protocol.
#[cfg(unix)]
fn fake_python(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = r#"#!/bin/sh
echo '{"type":"ready","python":"fake"}'
while IFS= read -r line; do
  case "$line" in
    *'"op":"execute"'*)
      run=$(printf '%s' "$line" | sed 's/.*"run":\([0-9]*\).*/\1/')
      echo "{\"type\":\"stream\",\"run\":$run,\"content\":{\"name\":\"stdout\",\"text\":\"hi\"}}"
      echo "{\"type\":\"done\",\"run\":$run,\"status\":\"ok\",\"execution_count\":$run}";;
    *'"op":"interrupt"'*)
      echo '{"type":"error","run":0,"content":{"ename":"KeyboardInterrupt"}}';;
  esac
done
"#;
    let file = dir.join("python3");
    std::fs::write(&file, script).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
async fn poll_until(owner: &str, id: &str, after: u64, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..50 {
        let answer = poll(KernelParams {
            owner: owner.into(),
            id: id.into(),
            run: None,
            code: None,
            after: Some(after),
            wait_ms: Some(200),
        })
        .await
        .unwrap();
        if done(&answer) {
            return answer;
        }
    }
    panic!("the kernel never answered");
}

#[cfg(unix)]
#[tokio::test]
async fn a_kernel_runs_a_cell_for_its_owner_only_and_stops_with_its_tab() {
    let root = temp("run");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake_python(&bin);
    let started = start(StartParams {
        owner: "w1:tab".into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: bin.to_string_lossy().into_owned(),
    })
    .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    poll_until("w1:tab", &id, 0, |answer| answer["state"] == "ready").await;

    let params = |owner: &str| KernelParams {
        owner: owner.into(),
        id: id.clone(),
        run: Some(7),
        code: Some("print('hi')".into()),
        after: None,
        wait_ms: None,
    };
    // Another page's call never reaches the kernel.
    assert_eq!(
        execute(&params("w2:tab")).unwrap_err().code,
        "notebook_not_found"
    );
    execute(&params("w1:tab")).unwrap();
    let answer = poll_until("w1:tab", &id, 0, |answer| {
        answer["frames"]
            .as_array()
            .is_some_and(|frames| frames.iter().any(|frame| frame["type"] == "done"))
    })
    .await;
    let frames = answer["frames"].as_array().unwrap();
    assert_eq!(frames[0]["type"], "stream");
    assert_eq!(frames[0]["run"], 7);
    assert_eq!(frames.last().unwrap()["run"], 7);
    // Acknowledged frames go.
    let next = answer["next"].as_u64().unwrap();
    let after = poll(KernelParams {
        after: Some(next),
        wait_ms: Some(0),
        ..params("w1:tab")
    })
    .await
    .unwrap();
    assert_eq!(after["frames"].as_array().unwrap().len(), 0);

    assert_eq!(stop_owner("w1:tab"), 1);
    assert_eq!(
        poll(params("w1:tab")).await.unwrap_err().code,
        "notebook_not_found"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn no_python_is_said_before_anything_starts() {
    let root = temp("none");
    let error = start(StartParams {
        owner: "w1:tab".into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: String::new(),
    })
    .unwrap_err();
    assert_eq!(error.code, "notebook_no_python");
    let _ = std::fs::remove_dir_all(&root);
}

fn inner_with(sizes: &[usize]) -> Inner {
    let mut inner = Inner {
        state: State::Ready,
        python: "python3".into(),
        detail: None,
        frames: VecDeque::new(),
        next: 0,
        bytes: 0,
        lost: false,
        stderr: String::new(),
    };
    for size in sizes {
        inner.frames.push_back((
            inner.next,
            *size,
            json!({ "type": "stream", "run": inner.next }),
        ));
        inner.next += 1;
        inner.bytes += size;
    }
    inner
}

#[test]
fn one_poll_answers_at_most_its_bytes_and_acknowledges_only_what_it_answered() {
    // Three frames of 6 bytes under a cap of 10: the first two do not fit together, so one goes now.
    let inner = inner_with(&[6, 6, 6]);
    let (frames, next) = answer_frames(&inner, 10);
    assert_eq!(frames.len(), 1);
    assert_eq!(next, 1);
    let (frames, next) = answer_frames(&inner, 12);
    assert_eq!(frames.len(), 2);
    assert_eq!(next, 2);
    // A frame larger than the cap still goes, alone, so a large image never blocks the ones after it.
    let inner = inner_with(&[50, 1]);
    let (frames, next) = answer_frames(&inner, 10);
    assert_eq!(frames.len(), 1);
    assert_eq!(next, 1);
    // All of them: `next` is past the last.
    let inner = inner_with(&[1, 1]);
    assert_eq!(answer_frames(&inner, 10).1, 2);
    assert_eq!(answer_frames(&inner_with(&[]), 10), (Vec::new(), 0));
}

/// A stand-in for Python that writes its pid, says ready and then reads nothing, so only a kill ends it.
#[cfg(unix)]
fn deaf_python(dir: &Path, pid_file: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\necho '{{\"type\":\"ready\"}}'\ntrap '' TERM\nwhile true; do sleep 1; done\n",
        pid_file.display()
    );
    let file = dir.join("python3");
    std::fs::write(&file, script).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
#[tokio::test]
async fn a_stopped_bridge_that_ignores_its_closed_stdin_is_killed_after_the_grace() {
    let root = temp("deaf");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let pid_file = root.join("pid");
    deaf_python(&bin, &pid_file);
    let started = start(StartParams {
        owner: "w9:deaf".into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: bin.to_string_lossy().into_owned(),
    })
    .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    poll_until("w9:deaf", &id, 0, |answer| answer["state"] == "ready").await;
    let pid = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .to_owned();
    assert!(alive(&pid));

    // Another owner cannot stop it.
    let stop_as = |owner: &str| KernelParams {
        owner: owner.into(),
        id: id.clone(),
        run: None,
        code: None,
        after: None,
        wait_ms: None,
    };
    assert_eq!(
        stop(&stop_as("w8:deaf")).unwrap_err().code,
        "notebook_not_found"
    );
    stop(&stop_as("w9:deaf")).unwrap();
    let deadline = std::time::Instant::now() + STOP_GRACE + Duration::from_secs(5);
    while alive(&pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "the bridge outlived its stop"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn a_bridge_that_reads_its_closed_stdin_leaves_at_once_and_its_poll_says_it_is_gone() {
    let root = temp("eof");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake_python(&bin);
    let started = start(StartParams {
        owner: "w7:eof".into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: bin.to_string_lossy().into_owned(),
    })
    .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    poll_until("w7:eof", &id, 0, |answer| answer["state"] == "ready").await;
    let shared = with_kernel(
        &KernelParams {
            owner: "w7:eof".into(),
            id: id.clone(),
            run: None,
            code: None,
            after: None,
            wait_ms: None,
        },
        |kernel| Ok(kernel.shared.clone()),
    )
    .unwrap();
    assert_eq!(stop_owner("w7:eof"), 1);
    // The fake's read loop ends on EOF well before the grace: the kernel ends, not killed.
    let deadline = std::time::Instant::now() + STOP_GRACE;
    loop {
        let state = shared.inner.lock().unwrap().state;
        if state == State::Exited {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "still {state:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Polls until the kernel is ready and, with `run`, that run's `done` came.
#[cfg(unix)]
async fn real_wait(
    owner: &str,
    id: &str,
    after: &mut u64,
    seen: &mut Vec<Value>,
    run: Option<u64>,
) {
    for _ in 0..600 {
        let answer = poll(KernelParams {
            owner: owner.into(),
            id: id.into(),
            run: None,
            code: None,
            after: Some(*after),
            wait_ms: Some(500),
        })
        .await
        .unwrap();
        *after = answer["next"].as_u64().unwrap();
        seen.extend(answer["frames"].as_array().unwrap().iter().cloned());
        assert_ne!(answer["state"], "failed", "{answer}");
        let finished = run.is_none_or(|run| {
            seen.iter()
                .any(|frame| frame["type"] == "done" && frame["run"] == run)
        });
        if answer["state"] == "ready" && finished {
            return;
        }
    }
    panic!("no answer: {seen:?}");
}

/// The real bridge with a real ipykernel, through the core's own calls: `MOMO_NOTEBOOK_PYTHON_BIN` names a folder whose
/// `python3` has ipykernel (a virtual environment's `bin`). A `queue.py` and a `json.py` beside the notebook do not
/// replace the bridge's modules; a cell keeps the kernel's state, an interrupt ends the running cell, and a stop
/// leaves no kernel.
#[cfg(unix)]
#[tokio::test]
#[ignore = "needs MOMO_NOTEBOOK_PYTHON_BIN: a Python with ipykernel"]
async fn the_real_bridge_runs_interrupts_and_stops_an_ipykernel() {
    let bin = std::env::var("MOMO_NOTEBOOK_PYTHON_BIN").expect("MOMO_NOTEBOOK_PYTHON_BIN");
    let root = temp("real");
    std::fs::write(root.join("queue.py"), "raise SystemExit('shadowed')\n").unwrap();
    std::fs::write(root.join("json.py"), "raise SystemExit('shadowed')\n").unwrap();
    let owner = "w5:real";
    let started = start(StartParams {
        owner: owner.into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: bin,
    })
    .unwrap();
    let id = started["id"].as_str().unwrap().to_owned();
    let mut after = 0;
    let mut seen: Vec<Value> = Vec::new();
    real_wait(owner, &id, &mut after, &mut seen, None).await;
    let cell = |run: u64, code: &str| KernelParams {
        owner: owner.into(),
        id: id.clone(),
        run: Some(run),
        code: Some(code.into()),
        after: None,
        wait_ms: None,
    };
    execute(&cell(1, "x = 41")).unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(1)).await;
    execute(&cell(2, "import time\nwhile True: time.sleep(0.1)")).unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    interrupt(&cell(2, "")).unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(2)).await;
    assert!(
        seen.iter()
            .any(|f| f["run"] == 2 && f["content"]["ename"] == "KeyboardInterrupt")
    );
    execute(&cell(3, "x + 1")).unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(3)).await;
    assert!(
        seen.iter()
            .any(|f| f["run"] == 3 && f["content"]["data"]["text/plain"] == "42")
    );

    let shared = with_kernel(&cell(0, ""), |kernel| Ok(kernel.shared.clone())).unwrap();
    assert_eq!(stop_owner(owner), 1);
    let deadline = std::time::Instant::now() + STOP_GRACE + Duration::from_secs(5);
    while shared.inner.lock().unwrap().state == State::Ready {
        assert!(
            std::time::Instant::now() < deadline,
            "the bridge outlived its stop"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = std::fs::remove_dir_all(&root);
}
