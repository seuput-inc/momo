//! Exercise the same clone, git object checks, local preflight and WAL as the page.
use super::*;
use std::fs;

async fn status(home: &Arc<HomeRepo>) -> Value {
    read(home, json!({"op":"status"})).await.unwrap()["snapshot"].take()
}

#[tokio::test]
async fn pipeline_counts_only_committed_transitions_and_never_includes_submissions() {
    use crate::home_repo::curator::{Kind, Proposal};

    let remote = Remote::new();
    let home = remote.connected("fixture-device").await;
    let pipeline = async || status(&home).await["automation"]["pipeline"].take();
    let empty = json!({
        "completedTurns":0, "trackerPreserved":0, "checksVerified":0,
        "candidatesCreated":0, "queued":0, "published":0, "rejected":0,
        "droppedByReason":{}, "nextCuratorAt":null, "quorumStatus":null,
    });
    home.record_pipeline("not-this-binding", PipelineEvent::CompletedTurn);
    assert_eq!(pipeline().await, empty);
    let binding = home.active_binding().unwrap();
    for event in [
        PipelineEvent::CompletedTurn,
        PipelineEvent::TrackerPreserved,
        PipelineEvent::CheckVerified,
        PipelineEvent::CandidateCreated,
        PipelineEvent::MissingSessionGeneration,
        PipelineEvent::NoVerifiedCheck,
        PipelineEvent::UnsupportedCommand,
        PipelineEvent::NoReusableCandidate,
    ] {
        home.record_pipeline(&binding, event);
    }
    let submission = Submission {
        proposal: Proposal {
            kind: Kind::Lesson,
            title: "Rebuild the cache".into(),
            problem: "Stale cache".into(),
            resolution: "Invalidate on schema change.".into(),
            applies_to: vec!["rust".into()],
            evidence: vec!["cargo test".into()],
            suggested_links: vec![],
        },
        source: "native-owner".into(),
        proof: "internal-proof".into(),
    };
    let mut blocked = submission.clone();
    blocked.proposal.resolution = "token=never-in-diagnostics".into();
    let send = async |s| home.propose(s, Arc::new(|| true)).await;
    for _ in 0..2 {
        send(submission.clone()).await.unwrap();
        assert_eq!(send(blocked.clone()).await, Err(Error::SecretDetected));
    }
    let mut expected = json!({
        "completedTurns":1, "trackerPreserved":1, "checksVerified":1,
        "candidatesCreated":1, "queued":1, "published":0, "rejected":1,
        "droppedByReason":{
            "firewall_blocked":1, "missing_session_generation":1,
            "no_verified_check":1, "unsupported_command":1, "no_reusable_candidate":1
        }, "quorumStatus":null,
    });
    let result = pipeline().await;
    assert!(
        result["nextCuratorAt"]
            .as_u64()
            .is_some_and(|ms| ms > momo_base::clock::wall_ms())
    );
    expected["nextCuratorAt"] = result["nextCuratorAt"].clone();
    assert_eq!(result, expected);
    let health = read(&home, json!({"op":"health"})).await.unwrap();
    assert_eq!(health["pipeline"], expected);
    // Priority makes this item immediately eligible, but a busy writer
    // will not be tried again until the scheduled background wake.
    let active = home.binding().unwrap();
    assert!(active.local.relock().inbox.expedite().unwrap());
    let retry = momo_base::clock::wall_ms() + 120_000;
    active.pipeline.schedule(retry);
    assert_eq!(pipeline().await["nextCuratorAt"], retry);
    let event = home.binding().unwrap().snapshot().unwrap();
    assert!(event.get("automation").is_none() && event.get("pipeline").is_none());
    for op in ["status", "health"] {
        assert_eq!(
            home.request(Channel::Read, json!({"op":op}), Arc::new(|| false), None)
                .await,
            Err(Error::Forbidden)
        );
    }
    assert_eq!(
        status(&remote.connected("another-device").await).await["automation"]["pipeline"],
        empty
    );
    assert_eq!(remote.count(), "1");
}

#[tokio::test]
async fn connect_and_sync_report_five_paths_and_a_count_before_checkout() {
    let remote = Remote::new();
    let home = remote.connected("original").await;
    let before = status(&home).await;
    let last_sync = &before["automation"]["lastSyncAt"];
    assert!(last_sync.as_u64().is_some_and(|ms| ms > 0));
    let dir = editor(&remote);
    fs::create_dir(dir.join(".config")).unwrap();
    fs::write(dir.join(".config/private.md"), "ignored content").unwrap();
    fs::write(dir.join("a.txt"), "irrelevant").unwrap();
    fs::write(dir.join("b.md"), vec![b'x'; firewall::FILE_LIMIT + 1]).unwrap();
    fs::write(dir.join("c.md"), "/Users/fixture-redact/Desktop").unwrap();
    fs::write(dir.join("d.md"), "# pass&#119;ord: fixture-redact").unwrap();
    fs::write(dir.join("e.md"), "fixture-redact@example.invalid").unwrap();
    fs::write(dir.join("f.md"), b"invalid\0binary").unwrap();
    push(&dir);

    let expected = json!({"total":7,"files":[
        {"path":".config/private.md","reason":"hidden"},
        {"path":"a.txt","reason":"not_markdown"},
        {"path":"b.md","reason":"too_large"},
        {"path":"c.md","reason":"private_path"},
        {"path":"d.md","reason":"secret"}
    ]});
    let incoming = remote.device("incoming");
    let request = json!({"op":"connect","repository":"sample/home"});
    let error = manage(&incoming, request).await.unwrap_err();
    assert_eq!(json!(error.blocked()), expected);
    assert_eq!(incoming.active_binding(), None);
    let error = sync(&home).await.unwrap_err();
    assert_eq!(json!(error.blocked()), expected);
    assert!(!format!("{error:?}").contains("fixture-redact"));

    let result = status(&home).await;
    assert_eq!(result["error"], "invalid_path");
    assert_eq!(result["sync"], "blocked");
    assert_eq!(result["blocked"], expected);
    let event = home.binding().unwrap().snapshot().unwrap();
    assert_eq!(event["error"], "invalid_path");
    assert_eq!(event.as_object().unwrap().len(), 7);
    assert!(event.get("blocked").is_none());
    assert!(!event.to_string().contains("private.md"));
    assert_eq!(result["head"], before["head"]);
    assert_eq!(&result["automation"]["lastSyncAt"], last_sync);
    assert!(!result.to_string().contains("fixture-redact"));
    let root = home.binding().unwrap().git.root.clone();
    assert!(!root.join("c.md").exists());
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before["head"]);
    git(
        &dir,
        &[
            "rm", "-r", "--", ".config", "a.txt", "b.md", "c.md", "d.md", "e.md", "f.md",
        ],
    );
    git(&dir, &["commit", "-m", "Remove rejected files"]);
    git(&dir, &["push", "origin", "HEAD:refs/heads/main"]);
    sync(&home).await.unwrap();
    let recovered = status(&home).await;
    assert!(recovered.get("blocked").is_none());
    assert_eq!(recovered["sync"], "clean");
    assert_eq!(recovered["head"], remote.tip());
    drop(home);
    let resumed = remote.restarted("original").await;
    assert_eq!(
        status(&resumed).await["automation"]["lastSyncAt"],
        recovered["automation"]["lastSyncAt"]
    );
}

#[tokio::test]
async fn diagnostic_budget_never_admits_a_partial_remote_tree() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let dir = editor(&remote);
    let prior = remote.tip();
    for i in 0..70 {
        fs::write(dir.join(format!("p{i:02}.md")), "Ordinary Markdown").unwrap();
    }
    fs::write(dir.join("unsafe.txt"), "metadata only").unwrap();
    fs::write(dir.join("p69.md"), "password=fixture-redact").unwrap();
    push(&dir);
    let error = sync(&home).await.unwrap_err();
    assert_eq!(
        json!(error.blocked()),
        json!({
            "files":[{"path":"unsafe.txt","reason":"not_markdown"}],"total":1,"truncated":true
        })
    );
    assert_eq!(status(&home).await["head"], prior);
    // Without a metadata refusal the late blob must still be inspected.
    git(&dir, &["rm", "unsafe.txt"]);
    push(&dir);
    let error = sync(&home).await.unwrap_err();
    assert_eq!(
        json!(error.blocked()),
        json!({
            "files":[{"path":"p69.md","reason":"secret"}],"total":1
        })
    );
    assert_eq!(status(&home).await["head"], prior);
    fs::write(dir.join("p69.md"), "Admitted").unwrap();
    push(&dir);
    sync(&home).await.unwrap();
    assert_eq!(status(&home).await["head"], remote.tip());
}

#[tokio::test]
async fn local_scan_collects_path_and_content_refusals_before_an_external_edit_conflict() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let root = home.binding().unwrap().git.root.clone();
    fs::write(root.join("bad.txt"), "not a document").unwrap();
    fs::write(root.join("draft.md"), "token=fixture-redact").unwrap();
    fs::write(root.join("regular.md"), "External edit").unwrap();
    let error = sync(&home).await.unwrap_err();
    assert_eq!(
        json!(error.blocked()),
        json!({"total":2,"files":[
            {"path":"bad.txt","reason":"not_markdown"},
            {"path":"draft.md","reason":"secret"}
        ]})
    );
    assert_eq!(remote.count(), "1");
    assert_eq!(
        fs::read_to_string(root.join("regular.md")).unwrap(),
        "External edit"
    );
}

#[tokio::test]
async fn save_does_not_publish_the_draft_or_reveal_a_matching_path() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    for (path, display, markdown, reason) in [
        ("safe.md", "safe.md", "token=fixture-redact", "secret"),
        (
            "notes.md",
            "notes.md",
            "# pass&#119;ord: fixture-redact",
            "secret",
        ),
        ("folder/ghp_abcdefghijklmnop.md", "…", "Safe", "secret"),
        ("../../fixture-redact.md", "…", "Safe", "invalid_path"),
        (".gitignore", ".gitignore", "Safe", "protected"),
    ] {
        let request = json!({"opId":"failed","expectedBlob":null,"path":path,"markdown":markdown});
        let error = write(&home, request).await.unwrap_err();
        assert_eq!(
            json!(error.blocked()),
            json!({"total":1,"files":[{"path":display,"reason":reason}]})
        );
        assert!(!format!("{error:?}").contains("fixture-redact"));
    }
    // Another window must not see an unpublished draft or its location.
    assert!(status(&home).await.get("blocked").is_none());
    assert!(
        !home
            .binding()
            .unwrap()
            .local
            .relock()
            .inbox
            .dirty()
            .unwrap()
    );
}
