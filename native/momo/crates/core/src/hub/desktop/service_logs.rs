use super::*;
use std::time::Duration;
use tokio::time::timeout;

const LIMIT: Duration = Duration::from_secs(10);

fn desktop(
    shell: Events,
    profile: &Path,
) -> (
    Desktop,
    std::sync::mpsc::Sender<()>,
    mpsc::UnboundedReceiver<()>,
) {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let (entered, starts) = mpsc::unbounded_channel();
    let before = move || {
        let _ = entered.send(());
        let _ = gate.relock().recv_timeout(LIMIT);
    };
    let (frames, receiver) = mpsc::unbounded_channel();
    let services = Services::new(shell, profile.to_owned(), json!({}), &frames);
    assert!(services.before_write.set(Arc::new(before)).is_ok());
    let pump = tokio::spawn(services.clone().listen(receiver));
    (
        Desktop {
            services,
            _frames: frames,
            pump,
        },
        release,
        starts,
    )
}

fn send(svc: &Services, n: usize) {
    svc.events.send(
        "memsync.log",
        &json!({
            "sync":1, "message":"skipped-project", "details":{"project": n}
        }),
    );
}

// The notification passes through the same receiver, after all the logs sent so far.
async fn received(svc: &Services) {
    let notified = svc.bots.homes_changed.notified();
    svc.events.send("remote.devices.peerLimitsSet", &json!({}));
    timeout(LIMIT, notified)
        .await
        .expect("control event stalled behind a log");
}

fn lines(profile: &Path) -> Vec<Value> {
    let (path, _) = runtime_log(profile, &Value::Null);
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[tokio::test]
async fn one_writer_drains_received_logs_before_the_connection_flushes_repeats() {
    let _lock = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let profile = tempfile::tempdir().unwrap();
    let (shell, _sender, mut pushes) = Events::capture();
    momo_base::ipc::pages::attach(shell.clone());
    let (d, release, mut starts) = desktop(shell.clone(), profile.path());
    let svc = d.services.clone();
    send(&svc, 0);
    timeout(LIMIT, starts.recv()).await.unwrap().unwrap();
    for i in 1..8 {
        send(&svc, i.min(5));
    }
    svc.events
        .send("desktop.sessionList", &json!({"key":"peer:log-test"}));
    received(&svc).await;
    assert!(std::iter::from_fn(|| pushes.try_recv().ok()).any(|frame| {
        let head: Value = serde_json::from_slice(frame.parts().0).unwrap();
        head["data"]["channel"] == "sessions:changed"
            && head["data"]["data"]["device"] == "log-test"
    }));
    // Every submitted blocking operation still holds its copy of the hook.
    let outstanding = Arc::strong_count(svc.before_write.get().unwrap()) - 1;
    let frames = d._frames.clone();
    assert!(ACTIVE.relock().replace(d).is_none());
    let closing = tokio::spawn(dispatch("desktop.teardown", json!({}), shell));
    timeout(LIMIT, frames.closed()).await.unwrap();
    assert!(!closing.is_finished());
    drop(release);
    timeout(LIMIT, closing).await.unwrap().unwrap().unwrap();
    let rows = lines(profile.path());
    let projects: Vec<_> = rows
        .iter()
        .map(|row| row["details"]["project"].as_u64())
        .collect();
    assert_eq!(outstanding, 1);
    assert_eq!(
        projects,
        [Some(0), Some(1), Some(2), Some(3), Some(4), Some(5), None]
    );
    assert!(rows.iter().all(|r| r["source"] == "memory-sync"));
    assert_eq!(rows[6]["details"]["count"], 2);
    assert_eq!(rows[6]["details"]["repeatOf"], "skipped-project");
}

#[tokio::test]
async fn a_failed_append_does_not_stop_the_next_report() {
    let _lock = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let profile = tempfile::tempdir().unwrap();
    // Fail create_dir_all without relying on permissions, then let the next append succeed.
    let dir = profile.path().join("logs");
    std::fs::write(&dir, "").unwrap();
    let (shell, _sender, _) = Events::capture();
    let (d, release, mut starts) = desktop(shell, profile.path());
    send(&d.services, 0);
    send(&d.services, 1);
    received(&d.services).await;
    timeout(LIMIT, starts.recv()).await.unwrap().unwrap();
    release.send(()).unwrap();
    timeout(LIMIT, starts.recv()).await.unwrap().unwrap();
    std::fs::remove_file(dir).unwrap();
    drop(release);
    timeout(LIMIT, d.stop(log_deadline())).await.unwrap();
    let rows = lines(profile.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["details"]["project"], 1);
}

#[tokio::test]
async fn a_stalled_writer_cannot_hold_shutdown_or_start_the_rest_after_timeout() {
    let _lock = crate::ipc::TEST_LOCK.lock().await;
    let _registry = crate::server::registry();
    let profile = tempfile::tempdir().unwrap();
    let (shell, _sender, _) = Events::capture();
    let (d, release, mut starts) = desktop(shell.clone(), profile.path());
    send(&d.services, 0);
    send(&d.services, 1);
    received(&d.services).await;
    timeout(LIMIT, starts.recv()).await.unwrap().unwrap();
    let frames = d._frames.clone();
    assert!(ACTIVE.relock().replace(d).is_none());
    tokio::time::pause();
    let closing = tokio::spawn(async move {
        crate::server::close_first(&shell).await.await;
    });
    frames.closed().await;
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(1), closing)
        .await
        .unwrap()
        .unwrap();
    // Only the already running append can still finish. The hook's sender goes
    // away with the writer, so this also waits for it before deleting the profile.
    drop(release);
    assert_eq!(timeout(LIMIT, starts.recv()).await.unwrap(), None);
    let rows = lines(profile.path());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["details"]["project"], 0);
}
