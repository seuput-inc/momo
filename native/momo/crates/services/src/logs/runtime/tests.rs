use super::*;

fn context() -> Context {
    Context {
        app_version: "1.2.3".into(),
        platform: "win32".into(),
        pid: 42,
        window_id: None,
        cwd: None,
    }
}

fn lines(file: &Path) -> Vec<String> {
    fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// 2026-12-09T00:00:00.000Z
const T0: u64 = 1_796_774_400_000;

#[test]
fn a_line_reads_as_mains() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("logs").join(FILE_NAME);
    let mut state = State::new();
    let report = json!({
        "source": "child-process",
        "message": "GPU process exited: crashed",
        "details": {"type": "GPU", "reason": "crashed", "exitCode": -1, "serviceName": null, "name": null},
    });
    append_at(&mut state, &file, &report, &context(), T0);
    assert_eq!(
        lines(&file),
        [
            r#"{"timestamp":"2026-12-09T00:00:00.000Z","appVersion":"1.2.3","platform":"win32","pid":42,"source":"child-process","message":"GPU process exited: crashed","details":{"type":"GPU","reason":"crashed","exitCode":-1,"serviceName":null,"name":null}}"#
        ]
    );
}

#[test]
fn a_report_is_bounded_as_main_bounds_it() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let mut state = State::new();
    let with_window = Context {
        window_id: Some(3),
        cwd: Some("/w".into()),
        ..context()
    };
    let long = "é".repeat(MAX_MESSAGE_LENGTH + 5);
    let report = json!({
        "source": "no-such-source",
        "stack": "at x",
        "line": 7,
        "column": "8",
        "details": {"nested": {"a": 1}, "list": [1], "flag": true, "text": "t"},
    });
    append_at(&mut state, &file, &report, &with_window, T0);
    let report = json!({"source": "hub", "message": long, "details": {"nested": {}}});
    append_at(&mut state, &file, &report, &context(), T0 + 1);
    let written = lines(&file);
    assert_eq!(
        written[0],
        r#"{"timestamp":"2026-12-09T00:00:00.000Z","appVersion":"1.2.3","platform":"win32","pid":42,"windowId":3,"cwd":"/w","source":"unknown","message":"Unknown runtime error","stack":"at x","line":7,"details":{"flag":true,"text":"t"}}"#
    );
    let second: Value = serde_json::from_str(&written[1]).unwrap();
    assert_eq!(
        second["message"],
        json!(format!("{}…", "é".repeat(MAX_MESSAGE_LENGTH)))
    );
    assert!(second.get("details").is_none());
}

#[test]
fn bridge_health_keeps_its_one_list() {
    let short = json!({"source": "bridge-health", "message": "m", "details": {"n": 1, "unavailable": [{"tab": "a"}]}});
    let (line, _, _) = line(&short, &context());
    assert_eq!(
        line["details"],
        json!({"n": 1, "unavailable": [{"tab": "a"}]})
    );
    let long = json!({"source": "bridge-health", "message": "m", "details": {"unavailable": ["x".repeat(MAX_DETAIL_VALUE_LENGTH)]}});
    let (line, _, _) = super::line(&long, &context());
    assert!(line.get("details").is_none());
    let other = json!({"source": "hub", "message": "m", "details": {"unavailable": [1]}});
    assert!(super::line(&other, &context()).0.get("details").is_none());
}

#[test]
fn a_full_log_moves_to_its_archive() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let archive = dir.path().join(format!("{FILE_NAME}.1"));
    fs::write(&archive, "old archive\n").unwrap();
    fs::write(&file, vec![b'x'; MAX_LOG_BYTES as usize]).unwrap();
    let mut state = State::new();
    append_at(
        &mut state,
        &file,
        &json!({"source": "hub", "message": "after"}),
        &context(),
        T0,
    );
    assert_eq!(fs::metadata(&archive).unwrap().len(), MAX_LOG_BYTES);
    assert_eq!(lines(&file).len(), 1);
    assert!(lines(&file)[0].contains(r#""message":"after""#));
}

#[test]
fn copies_fold_into_one_count_line() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let mut state = State::new();
    let same = json!({"source": "hub", "message": "same"});
    for at in [0, 100, 200] {
        append_at(&mut state, &file, &same, &context(), T0 + at);
    }
    assert_eq!(lines(&file).len(), 1);
    // A new line tells the copies before it.
    append_at(
        &mut state,
        &file,
        &json!({"source": "hub", "message": "other"}),
        &context(),
        T0 + 300,
    );
    let written = lines(&file);
    assert_eq!(written.len(), 3);
    assert_eq!(
        written[1],
        r#"{"timestamp":"2026-12-09T00:00:00.200Z","appVersion":"1.2.3","platform":"win32","pid":42,"source":"hub","message":"repeated 2 times in 200 ms","details":{"repeatOf":"same","count":2,"spanMs":200,"first":"2026-12-09T00:00:00.000Z"}}"#
    );
    assert!(written[2].contains(r#""message":"other""#));
    // A copy after the count is counted again, and told once its copies stopped.
    append_at(&mut state, &file, &same, &context(), T0 + 400);
    assert_eq!(
        settle_every(&mut state, T0 + 400 + REPEAT_WINDOW_MS - 1),
        Some(T0 + 400 + REPEAT_WINDOW_MS)
    );
    assert_eq!(lines(&file).len(), 3);
    settle_every(&mut state, T0 + 400 + REPEAT_WINDOW_MS);
    let written = lines(&file);
    assert_eq!(written.len(), 4);
    assert!(written[3].contains(r#""message":"repeated 1 times in 100 ms""#));
    assert!(state.is_empty());
}

#[test]
fn a_repeat_that_never_pauses_is_told_every_minute() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let mut state = State::new();
    let same = json!({"source": "hub", "message": "same"});
    let mut at = 0;
    while at <= REPEAT_REPORT_MS {
        append_at(&mut state, &file, &same, &context(), T0 + at);
        at += 5_000;
    }
    let written = lines(&file);
    assert_eq!(written.len(), 2);
    assert!(written[1].contains(r#""message":"repeated 12 times in 60000 ms""#));
}

#[test]
fn past_the_fold_limit_the_oldest_is_told_and_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let mut state = State::new();
    for n in 0..=MAX_FOLDS {
        append_at(
            &mut state,
            &file,
            &json!({"source": "hub", "message": format!("line {n}")}),
            &context(),
            T0,
        );
    }
    assert_eq!(state[0].1.len(), MAX_FOLDS);
    assert_eq!(state[0].1[0].message, "line 1");
}

#[test]
fn flush_all_writes_the_counts_not_written_yet() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    let same = json!({"source": "hub", "message": "flush me"});
    append(&file, &same, &context());
    append(&file, &same, &context());
    flush_all();
    let written = lines(&file);
    assert_eq!(written.len(), 2);
    assert!(written[1].contains(r#""message":"repeated 1 times in "#));
}

#[test]
fn the_method_writes_only_a_runtime_log() {
    let dir = tempfile::tempdir().unwrap();
    let call = |file: PathBuf| {
        let params = json!({"file": file, "context": context(), "report": {"source": "hub", "message": "m"}});
        let (events, _sender, _frames) = crate::server::Events::capture();
        let call = crate::server::Call {
            params: serde_json::value::to_raw_value(&params).unwrap(),
            scope: crate::server::Scope::detached(),
            bin: None,
            events,
        };
        call.params::<RuntimeLine>()
            .and_then(|line| line.write())
            .map_err(|fault| fault.code.to_string())
    };
    assert_eq!(
        call(dir.path().join("prefs.json")),
        Err("invalid_params".into())
    );
    assert_eq!(call(PathBuf::from(FILE_NAME)), Err("invalid_params".into()));
    let file = dir.path().join("logs").join(FILE_NAME);
    assert_eq!(call(file.clone()), Ok(()));
    assert_eq!(lines(&file).len(), 1);
}

#[test]
fn sources_preserve_the_desktop_contract() {
    assert_eq!(
        SOURCES,
        &[
            "react-render",
            "react-uncaught",
            "react-recoverable",
            "window-error",
            "unhandled-rejection",
            "renderer-console",
            "renderer-load",
            "preload",
            "renderer-process",
            "renderer-unresponsive",
            "application-resources",
            "child-process",
            "main-uncaught",
            "main-unhandled-rejection",
            "error-toast",
            "background-task",
            "core-shutdown",
            "startup-timing",
            "turn-resume",
            "hub",
            "core-loss",
            "tab-layout",
            "autopilot",
            "app-update",
            "omp-update",
            "ai-memory",
            "disk-care",
            "main-thread-hang",
            "web-reload",
            "remote-tab",
            "session-delete",
            "session-handoff",
            "turn-stop",
            "credit-spend",
            "remote-link",
            "gpu-fallback",
            "launch-guard",
            "app-quit",
            "user-data-migration",
            "setup",
            "keep-awake",
            "remote",
            "memory-sync",
            "settle-watch",
            "sidecar-restart",
            "omp-slow-start",
            "omp-start-input",
            "process-priority",
            "omp-reap",
            "session-processes",
            "session-owner",
            "bridge-health",
            "goal-time-limit",
            "turn-stages",
            "chain-stall",
            "console-window",
            "slow-step",
            "turn-wait",
            "machine-state",
            "routines",
            "memory",
            "sidebar",
            "notify",
            "transcript-seed",
            "unknown"
        ]
    );
}

#[test]
fn a_paired_pages_negative_window_id_is_kept() {
    let context: Context = serde_json::from_value(
        json!({"appVersion": "1.2.3", "platform": "darwin", "pid": 42, "windowId": -3}),
    )
    .unwrap();
    assert_eq!(context.window_id, Some(-3));
    assert_eq!(
        serde_json::to_value(&context).unwrap()["windowId"],
        json!(-3)
    );
}
