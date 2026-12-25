//! `agy acp` until it answers `initialize`: a silent process, noise before the answer, several starts at once.

use super::*;

const HUNG: Duration = Duration::from_secs(2);
const HEALTHY: Duration = Duration::from_secs(10);

/// An `agy` that runs `before` at each launch and then plays [`FULL`]. Each launch adds its pid to `dir/pids`.
fn agy_after(dir: &Path, before: &str) -> PathBuf {
    let inner = dir.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    let agy = media_agy(&inner, &FULL);
    fake_agy(
        dir,
        "1.5.23",
        &format!(
            "echo $$ >> \"{}\"\n{before}\nexec \"{}\" \"$@\"",
            dir.join("pids").display(),
            agy.display()
        ),
    )
}

/// The first `hung` launches of an [`agy_after`] in `dir` say nothing and never end.
fn silent_for(dir: &Path, hung: usize) -> String {
    format!(
        "[ $(wc -l < \"{}\") -le {hung} ] && exec sleep 600",
        dir.join("pids").display()
    )
}

fn launches(dir: &Path) -> Vec<u32> {
    std::fs::read_to_string(dir.join("pids"))
        .unwrap_or_default()
        .lines()
        .map(|pid| pid.trim().parse().unwrap())
        .collect()
}

fn failures(events: &[AgentEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Error { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect()
}

/// #1045: a bot's reply ended with `operation timed out: agy acp initialize`. The silent process is ended and the
/// message goes out on the next one.
#[tokio::test]
async fn a_silent_agy_is_ended_and_started_once_more() {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), &silent_for(dir.path(), 1));
    let adapter = AntigravityCliAdapter::with_binary(agy).with_initialize_waits([HUNG, HEALTHY]);
    let (mut session, mut events) = media_tab(&adapter, dir.path(), None).await;
    adapter
        .send_turn(&session, media_turn("hello", 1, Vec::new()))
        .await
        .unwrap();
    let seen = until_finished(&mut events).await;

    assert_eq!(failures(&seen), [""; 0]);
    assert_eq!(reply_text(&seen), "Recovered answer.");
    let pids = launches(dir.path());
    assert_eq!(pids.len(), 2);
    assert!(!crate::sys::alive(pids[0]), "the silent process still runs");
    assert_eq!(prompts_sent(&dir.path().join("inner")).len(), 1);
    assert_eq!(adapter.shared_pool_stats(), (1, 0));
    adapter.stop(&mut session).await.unwrap();
}

/// Two silent processes end the turn with one error, neither outlives it, and the next message starts afresh.
#[tokio::test]
async fn an_agy_silent_twice_fails_the_turn_and_not_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), &silent_for(dir.path(), 2));
    let adapter = AntigravityCliAdapter::with_binary(agy).with_initialize_waits([HUNG, HUNG]);
    let (mut session, mut events) = media_tab(&adapter, dir.path(), None).await;
    adapter
        .send_turn(&session, media_turn("lost", 1, Vec::new()))
        .await
        .unwrap();
    let seen = until_finished(&mut events).await;

    assert_eq!(
        failures(&seen),
        ["operation timed out: agy acp initialize (started twice)"]
    );
    assert_eq!(finished_handle(&seen).0, TurnFinishReason::Error);
    let pids = launches(dir.path());
    assert_eq!(pids.len(), 2, "one restart, never a loop");
    assert!(pids.iter().all(|pid| !crate::sys::alive(*pid)), "{pids:?}");
    assert_eq!(adapter.shared_pool_stats(), (0, 0));

    adapter
        .send_turn(&session, media_turn("again", 2, Vec::new()))
        .await
        .unwrap();
    let seen = until_finished(&mut events).await;
    assert_eq!(failures(&seen), [""; 0]);
    assert_eq!(reply_text(&seen), "Recovered answer.");
    assert_eq!(launches(dir.path()).len(), 3);
    adapter.stop(&mut session).await.unwrap();
}

/// Stop during the restart ends the turn at once and takes the second process along.
#[tokio::test]
async fn a_stop_during_the_restart_leaves_no_agy() {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), &silent_for(dir.path(), 2));
    let adapter = AntigravityCliAdapter::with_binary(agy).with_initialize_waits([HUNG, HEALTHY]);
    let (mut session, mut events) = media_tab(&adapter, dir.path(), None).await;
    adapter
        .send_turn(&session, media_turn("hello", 1, Vec::new()))
        .await
        .unwrap();
    tokio::time::timeout(HEALTHY, async {
        while launches(dir.path()).len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("agy is started once more");
    adapter.interrupt(&session).await.unwrap();
    let seen = until_finished(&mut events).await;

    assert_eq!(finished_handle(&seen).0, TurnFinishReason::Interrupted);
    assert_eq!(error_codes(&seen), ["antigravity_not_sent_notice"]);
    assert_eq!(adapter.shared_pool_stats(), (0, 0));
    let pids = launches(dir.path());
    tokio::time::timeout(HEALTHY, async {
        while pids.iter().any(|pid| crate::sys::alive(*pid)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("no agy outlives the stop");
    assert_eq!(launches(dir.path()).len(), 2);
    adapter.stop(&mut session).await.unwrap();
}

/// One turn on an agy that prints `noise` before it answers `initialize`: answered by that same process.
async fn answers_after(noise: &str) {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), noise);
    let adapter = AntigravityCliAdapter::with_binary(agy).with_initialize_waits([HEALTHY, HEALTHY]);
    let (mut session, mut events) = media_tab(&adapter, dir.path(), None).await;
    adapter
        .send_turn(&session, media_turn("hello", 1, Vec::new()))
        .await
        .unwrap();
    let seen = until_finished(&mut events).await;
    assert_eq!(failures(&seen), [""; 0]);
    assert_eq!(reply_text(&seen), "Recovered answer.");
    assert_eq!(launches(dir.path()).len(), 1);
    adapter.stop(&mut session).await.unwrap();
}

/// A line in the computer's own code page (CP949 here), as a Windows tool prints it, is no end of the stream.
#[tokio::test]
async fn a_line_that_is_no_utf8_does_not_end_the_stream() {
    answers_after(r"printf '\307\321\261\333\n'; echo 'plain banner'").await;
}

/// Nobody reads a chat's queue before `initialize` is answered, so notices ahead of the answer must not wait for room
/// in it: the answer behind them was never read, and the start timed out.
#[tokio::test]
async fn notices_before_the_answer_wait_for_no_reader() {
    answers_after(
        r#"i=0; while [ $i -lt 600 ]; do echo '{"jsonrpc":"2.0","method":"_agy/status","params":{}}'; i=$((i+1)); done"#,
    )
    .await;
}

/// Bots of a group start at once, one process each. Every first process is silent, and each chat gets its own second one.
#[tokio::test]
async fn several_chats_starting_at_once_each_recover() {
    let dirs: Vec<_> = (0..4).map(|_| tempfile::tempdir().unwrap()).collect();
    let mut chats = Vec::new();
    for (i, dir) in dirs.iter().enumerate() {
        let agy = agy_after(dir.path(), &silent_for(dir.path(), 1));
        let adapter =
            AntigravityCliAdapter::with_binary(agy).with_initialize_waits([HUNG, HEALTHY]);
        let mut spec = SessionSpec::new(format!("tab-{i}"), dir.path());
        spec.approval_mode = ApprovalMode::FullAccess;
        let (session, events) = start_session(&adapter, spec).await;
        adapter
            .send_turn(&session, media_turn("hello", 1, Vec::new()))
            .await
            .unwrap();
        chats.push((adapter, session, events));
    }
    for ((adapter, mut session, mut events), dir) in chats.into_iter().zip(&dirs) {
        let seen = until_finished(&mut events).await;
        assert_eq!(failures(&seen), [""; 0]);
        assert_eq!(launches(dir.path()).len(), 2);
        adapter.stop(&mut session).await.unwrap();
    }
}

/// Callers of one server share its restart too: two processes for all of them, not two each.
#[tokio::test]
async fn callers_of_one_server_share_its_restart() {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), &silent_for(dir.path(), 1));
    let pool = AcpSharedServerPool::initializing_within([HUNG, HEALTHY], Duration::ZERO);
    let spec = SessionSpec::new("tab-shared", dir.path());
    let key = AcpServerKey::from_spec(agy, false, &spec, &spec.env, true, pool.pool_revision());
    let (a, b, c) = tokio::join!(
        pool.acquire(key.clone()),
        pool.acquire(key.clone()),
        pool.acquire(key)
    );
    let leases = [a.unwrap(), b.unwrap(), c.unwrap()];
    assert!(
        leases
            .iter()
            .all(|lease| lease.server_id() == leases[0].server_id())
    );
    assert_eq!(launches(dir.path()).len(), 2);
    assert_eq!(pool.stats(), (1, 0));
}

/// An account or setting changed during the silence retires the server's key: no new process starts under the old one.
#[tokio::test]
async fn a_retired_server_is_not_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let agy = agy_after(dir.path(), &silent_for(dir.path(), 1));
    let pool = AcpSharedServerPool::initializing_within([HUNG, HEALTHY], Duration::ZERO);
    let spec = SessionSpec::new("tab-retired", dir.path());
    let key = AcpServerKey::from_spec(agy, false, &spec, &spec.env, true, pool.pool_revision());
    let changed = async {
        while launches(dir.path()).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        pool.bump_revision_and_drain_all();
    };
    let (started, ()) = tokio::join!(pool.acquire(key), changed);
    assert!(matches!(started, Err(AgentError::Timeout { .. })));
    let pids = launches(dir.path());
    assert_eq!(pids.len(), 1);
    assert!(!crate::sys::alive(pids[0]));
    assert_eq!(pool.stats(), (0, 0));
}
