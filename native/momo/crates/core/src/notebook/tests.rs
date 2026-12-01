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
