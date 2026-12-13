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
        stop: Notify::new(),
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

/// Writes an executable script without opening its inode for writing in this process: another
/// test forking at the same time cannot inherit a writable descriptor and make Linux `execve`
/// fail with `ETXTBSY`.
#[cfg(unix)]
fn write_script(dir: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    let pending = dir.join(format!("{name}.tmp"));
    let status = std::process::Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$0""#])
        .arg(&pending)
        .arg(script)
        .status()
        .unwrap();
    assert!(status.success());
    let file = std::fs::File::open(&pending).unwrap();
    file.set_permissions(std::fs::Permissions::from_mode(0o755))
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::fs::rename(pending, dir.join(name)).unwrap();
}

/// A stand-in for Python: it ignores the bridge it is handed and speaks the bridge's protocol. The core runs it with
/// `PATH` set to its own folder alone (the kernel gets main's PATH), so it uses the shell's builtins only.
#[cfg(unix)]
fn fake_python(dir: &Path) {
    let script = r#"#!/bin/sh
echo '{"type":"ready","python":"fake"}'
while IFS= read -r line; do
  case "$line" in
    *'"op":"execute"'*)
      run=${line#*\"run\":}
      run=${run%%[!0-9]*}
      echo "{\"type\":\"stream\",\"run\":$run,\"content\":{\"name\":\"stdout\",\"text\":\"hi\"}}"
      echo "{\"type\":\"done\",\"run\":$run,\"status\":\"ok\",\"execution_count\":$run}";;
    *'"op":"interrupt"'*)
      echo '{"type":"error","run":0,"content":{"ename":"KeyboardInterrupt"}}';;
  esac
done
"#;
    write_script(dir, "python3", script);
}

/// Polls until `done` holds, for at most 20 s. A poll that finds frames answers at once without waiting, so each
/// round also sleeps: on this current-thread runtime the reader task takes the bridge's next line only while the test
/// waits (a run's `stream` and `done` arrive as two writes, and CI's runners often read them apart).
#[cfg(unix)]
async fn poll_until(owner: &str, id: &str, after: u64, done: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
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
        assert!(
            tokio::time::Instant::now() < deadline,
            "the kernel never answered: {answer}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_kernel_runs_a_cell_for_its_owner_only_and_stops_with_its_tab() {
    let root = temp("run");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake_python(&bin);
    let started = start(StartParams {
        pending: None,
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
        pending: None,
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
    // PATH contains only the fake Python. Use one process and never read its stdin.
    let script = format!(
        "#!/bin/sh\necho $$ > '{}'\necho '{{\"type\":\"ready\"}}'\ntrap '' TERM\nexec /bin/sleep 120\n",
        pid_file.display()
    );
    write_script(dir, "python3", &script);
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
        pending: None,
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
    // The writer cannot drain a cell larger than the pipe. Stop must bypass it and the full queue.
    let mut cell = stop_as("w9:deaf");
    cell.run = Some(1);
    cell.code = Some("x".repeat(MAX_CODE_BYTES));
    execute(&cell).unwrap();
    tokio::task::yield_now().await;
    let full = (0..=INPUT_CAPACITY)
        .find_map(|_| interrupt(&cell).err())
        .unwrap();
    assert_eq!(full.code, "notebook_not_ready");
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
        pending: None,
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

/// Whether a process with this id runs.
fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\"")))
    }
}

fn kill_pid(pid: u32) {
    #[cfg(unix)]
    let status = std::process::Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status();
    #[cfg(windows)]
    let status = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .stdout(Stdio::null())
        .status();
    assert!(status.is_ok_and(|status| status.success()));
}

async fn gone_within(pid: u32, limit: Duration, what: &str) {
    let deadline = std::time::Instant::now() + limit;
    while pid_alive(pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "{what} {pid} outlived its end"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A real kernel's own process id and its parent's (the bridge), asked through a cell.
async fn real_pids(
    owner: &str,
    id: &str,
    run: u64,
    after: &mut u64,
    seen: &mut Vec<Value>,
) -> (u32, u32) {
    execute(&KernelParams {
        owner: owner.into(),
        id: id.into(),
        run: Some(run),
        code: Some("import os\nf'{os.getpid()} {os.getppid()}'".into()),
        after: None,
        wait_ms: None,
    })
    .unwrap();
    real_wait(owner, id, after, seen, Some(run)).await;
    let text = seen
        .iter()
        .find(|f| f["run"] == run && f["type"] == "execute_result")
        .and_then(|f| f["content"]["data"]["text/plain"].as_str())
        .expect("the process ids");
    let mut pids = text
        .trim_matches('\'')
        .split(' ')
        .map(|pid| pid.parse::<u32>().unwrap());
    (pids.next().unwrap(), pids.next().unwrap())
}

fn real_start(owner: &str, root: &Path, variable: &str) -> String {
    let bin = std::env::var(variable).unwrap_or_else(|_| panic!("{variable}"));
    let started = start(StartParams {
        pending: None,
        owner: owner.into(),
        root: root.to_string_lossy().into_owned(),
        path: root.join("a.ipynb").to_string_lossy().into_owned(),
        path_env: bin,
    })
    .unwrap();
    started["id"].as_str().unwrap().to_owned()
}

/// The real bridge with a real ipykernel, through the core's own calls: `MOMO_NOTEBOOK_PYTHON_BIN` names a folder whose
/// `python3` (`python.exe` on Windows) has ipykernel (a virtual environment's `bin` or `Scripts`). A `queue.py` and a
/// `json.py` beside the notebook do not replace the bridge's modules; a cell keeps the kernel's state, an interrupt
/// ends the running cell, `input()` is refused, and a stop leaves neither the bridge nor the kernel.
#[tokio::test]
#[ignore = "needs MOMO_NOTEBOOK_PYTHON_BIN: a Python with ipykernel"]
async fn the_real_bridge_runs_interrupts_and_stops_an_ipykernel() {
    let root = temp("real");
    std::fs::write(root.join("queue.py"), "raise SystemExit('shadowed')\n").unwrap();
    std::fs::write(root.join("json.py"), "raise SystemExit('shadowed')\n").unwrap();
    let owner = "w5:real";
    let id = real_start(owner, &root, "MOMO_NOTEBOOK_PYTHON_BIN");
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
            .any(|f| f["run"] == 2 && f["content"]["ename"] == "KeyboardInterrupt"),
        "{seen:?}"
    );
    execute(&cell(3, "x + 1")).unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(3)).await;
    assert!(
        seen.iter()
            .any(|f| f["run"] == 3 && f["content"]["data"]["text/plain"] == "42")
    );
    execute(&cell(4, "input('name? ')")).unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(4)).await;
    assert!(
        seen.iter().any(|f| f["run"] == 4
            && f["type"] == "error"
            && f["content"]["ename"] == "StdinNotImplementedError"),
        "{seen:?}"
    );
    let (kernel, bridge) = real_pids(owner, &id, 5, &mut after, &mut seen).await;
    assert!(pid_alive(kernel) && pid_alive(bridge));
    // The connection file (the key to the kernel's sockets) is gone once the kernel read it: a bridge killed with the
    // app leaves none behind in the temp folder.
    execute(&cell(
        6,
        "import os
from ipykernel.kernelapp import IPKernelApp
os.path.exists(IPKernelApp.instance().abs_connection_file)",
    ))
    .unwrap();
    real_wait(owner, &id, &mut after, &mut seen, Some(6)).await;
    assert!(
        seen.iter()
            .any(|f| f["run"] == 6 && f["content"]["data"]["text/plain"] == "False"),
        "{seen:?}"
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
    gone_within(bridge, Duration::from_secs(5), "the bridge").await;
    gone_within(kernel, Duration::from_secs(10), "the kernel").await;
    let _ = std::fs::remove_dir_all(&root);
}

/// A bridge killed from outside (a crash, a task manager) takes its kernel with it, and the view hears that it ended.
#[tokio::test]
#[ignore = "needs MOMO_NOTEBOOK_PYTHON_BIN: a Python with ipykernel"]
async fn a_killed_bridge_leaves_no_kernel() {
    let root = temp("killed");
    let owner = "w6:killed";
    let id = real_start(owner, &root, "MOMO_NOTEBOOK_PYTHON_BIN");
    let mut after = 0;
    let mut seen: Vec<Value> = Vec::new();
    real_wait(owner, &id, &mut after, &mut seen, None).await;
    let (kernel, bridge) = real_pids(owner, &id, 1, &mut after, &mut seen).await;
    kill_pid(bridge);
    let mut ended = false;
    for _ in 0..40 {
        let answer = poll(KernelParams {
            owner: owner.into(),
            id: id.clone(),
            run: None,
            code: None,
            after: Some(after),
            wait_ms: Some(500),
        })
        .await
        .unwrap();
        after = answer["next"].as_u64().unwrap();
        if answer["state"] == "exited" {
            ended = true;
            break;
        }
    }
    assert!(ended, "the view never heard the bridge end");
    gone_within(kernel, Duration::from_secs(15), "the kernel").await;
    stop_owner(owner);
    let _ = std::fs::remove_dir_all(&root);
}

/// A Python without ipykernel says so instead of failing: `MOMO_NOTEBOOK_BARE_PYTHON_BIN` names one.
#[tokio::test]
#[ignore = "needs MOMO_NOTEBOOK_BARE_PYTHON_BIN: a Python without ipykernel"]
async fn a_python_without_ipykernel_is_missing() {
    let root = temp("bare");
    let owner = "w4:bare";
    let id = real_start(owner, &root, "MOMO_NOTEBOOK_BARE_PYTHON_BIN");
    let mut found = false;
    for _ in 0..100 {
        let answer = poll(KernelParams {
            owner: owner.into(),
            id: id.clone(),
            run: None,
            code: None,
            after: Some(0),
            wait_ms: Some(300),
        })
        .await
        .unwrap();
        if answer["state"] == "missing" {
            found = true;
            break;
        }
    }
    assert!(found, "the bare Python was never said to lack ipykernel");
    stop_owner(owner);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn retry_busy_retries_transient_executable_file_busy_and_stops_on_other_errors() {
    let mut attempts = 0u32;
    let value = retry_busy(|| {
        attempts += 1;
        if attempts < 3 {
            Err(std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy))
        } else {
            Ok(42)
        }
    })
    .unwrap();
    assert_eq!(value, 42);
    assert_eq!(attempts, 3);

    let mut other_attempts = 0u32;
    let err = retry_busy::<()>(|| {
        other_attempts += 1;
        Err(std::io::Error::from(std::io::ErrorKind::NotFound))
    })
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(other_attempts, 1);

    let mut exhausted = 0u32;
    let err = retry_busy::<()>(|| {
        exhausted += 1;
        Err(std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy))
    })
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::ExecutableFileBusy);
    assert_eq!(exhausted, 5);
}
