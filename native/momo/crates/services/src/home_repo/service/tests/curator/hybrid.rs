use super::*;

fn advice() -> Assistance {
    Assistance {
        model: "Alternate".into(),
        edits: vec![DocumentEdit {
            path: "lessons/atomic.md".into(),
            markdown: "# Atomic update\n\nCheck the revision before saving.\n".into(),
            expected_blob: None,
        }],
    }
}

async fn engine(home: &Arc<HomeRepo>) -> Value {
    read(home, json!({"op":"status"})).await.unwrap()["snapshot"]["curator"].take()
}

#[tokio::test]
async fn refused_pushes_back_off_across_restart_then_publish_without_repeating_inference() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    *port.advisor.relock() = Some(Box::new(|| Some(advice())));
    remote.server(&["config", "receive.maxInputSize", "1"]);
    submit(&home).await;
    assert_eq!(curate(&home).await, Err(Error::RemoteRejected));
    assert!(port.advisor.relock().is_none());
    *port.advisor.relock() = Some(Box::new(|| panic!("retry billed a second model call")));

    // A restart reconciles the original attempt. It must not retry an
    // urgent correction until the next deadline.
    drop(home);
    let home = remote.restarted("a").await;
    home.register_curator(port.clone()).unwrap();
    let run = home.clone();
    tokio::task::spawn_blocking(move || run.sync_background())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(port.term.load(Ordering::Acquire), 1);
    let binding = home.binding().unwrap();
    for minutes in [2, 4, 60] {
        {
            let local = binding.local.relock();
            let (at, wait): (u64, u64) = local.inbox.get("curator.pushRetry").unwrap().unwrap();
            assert_eq!(wait, minutes * 60_000);
            assert_eq!(
                local.inbox.remaining(at + wait - 1).unwrap(),
                Some(Duration::from_millis(1))
            );
            assert_eq!(
                local.inbox.remaining(at + wait).unwrap(),
                Some(Duration::ZERO)
            );
            // Advance to the deadline and skip intermediate doublings.
            let prior = if minutes == 4 { 32 * 60_000 } else { wait };
            local.inbox.put("curator.pushRetry", &(0, prior)).unwrap();
        }
        if minutes == 60 {
            break;
        }
        let run = home.clone();
        assert_eq!(
            tokio::task::spawn_blocking(move || run.sync_background())
                .await
                .unwrap(),
            Err(Error::RemoteRejected)
        );
    }
    remote.server(&["config", "--unset", "receive.maxInputSize"]);
    tokio::task::spawn_blocking(move || home.sync_background())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remote.count(), "2");
    assert_eq!(port.term.load(Ordering::Acquire), 4);
    let local = binding.local.relock();
    assert_eq!(local.inbox.count().unwrap(), 0);
    assert!(
        local
            .inbox
            .get::<Value>("curator.pushRetry")
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn only_the_local_receipt_records_the_model_that_actually_published() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    assert_eq!(engine(&home).await, json!({"mode":"rules"}));
    *port.advisor.relock() = Some(Box::new(|| Some(advice())));
    assert_eq!(engine(&home).await, json!({"mode":"ai","model":"Selected"}));
    submit(&home).await;
    curate(&home).await.unwrap();
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    let oid = remote.tip();
    assert_eq!(remote.count(), "2");
    assert_eq!(
        remote.server(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(
        remote.server(&["ls-tree", "-r", "--name-only", "HEAD"]),
        ".gitignore\nAGENTS.md\nindex.md\nlessons/atomic.md"
    );
    assert!(!remote.server(&["show", "HEAD"]).contains("Alternate"));
    drop(home);
    let reopened = remote.restarted("a").await;
    let receipts = read(&reopened, json!({"op":"learning"})).await.unwrap();
    assert_eq!(
        receipts["receipts"][0]["curator"],
        json!({"mode":"ai","model":"Alternate"})
    );
    assert_eq!(receipts["receipts"][0]["commit"], oid);
    manage(
        &reopened,
        json!({"op":"revert","oid":oid,"expectedHead":oid}),
    )
    .await
    .unwrap();
    assert_eq!(remote.count(), "3");
    assert!(
        !remote
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains("atomic.md")
    );
}

#[tokio::test]
async fn a_missing_or_unsafe_answer_uses_the_original_rules_without_rejecting_the_proposal() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let pinned = save(
        &home,
        "pinned.md",
        None,
        "---\npinned: true\n---\n# Preserve\n",
    )
    .await;
    let custom = save(&home, "custom.md", None, "---\ncolor: red\n---\n# User\n").await;
    let large = "a".repeat(firewall::FILE_LIMIT + 1);
    let agents = remote.server(&["rev-parse", "HEAD:AGENTS.md"]);
    let ignore = remote.server(&["rev-parse", "HEAD:.gitignore"]);
    let cases = [
        ("", None, ""),
        ("bad.md", None, "password: never-publish"),
        ("bad.md", None, large.as_str()),
        ("bad.md", None, "[[missing.md]]"),
        ("../outside.md", None, "Outside"),
        ("lessons/AGENTS.md", None, "Instructions"),
        ("AGENTS.md", Some(agents), "Replace instructions"),
        (".gitignore", Some(ignore), "Ignore everything"),
        ("pinned.md", Some(pinned), "Overwrite"),
        ("custom.md", Some(custom), "Drop frontmatter"),
    ];
    let count = cases.len();
    for (i, (path, blob, content)) in cases.into_iter().enumerate() {
        let mut result = advice();
        result.edits[0] = DocumentEdit {
            path: path.into(),
            expected_blob: blob,
            markdown: content.into(),
        };
        *port.advisor.relock() = Some(Box::new(move || (!path.is_empty()).then_some(result)));
        port.edits.relock()[0].path = format!("lessons/safe-{i}.md");
        submit_titled(&home, &format!("Case {i}")).await;
        curate(&home).await.unwrap();
        assert_eq!(port.prepared.load(Ordering::Acquire), i + 1);
        assert_eq!(
            remote.server(&["show", "--name-only", "--format=", "HEAD"]),
            format!("lessons/safe-{i}.md")
        );
    }
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    let receipts = history["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), count);
    assert!(
        receipts
            .iter()
            .all(|r| r["state"] == "published" && r["curator"] == json!({"mode":"rules"}))
    );
    assert!(home.verified());
    assert!(port.active.relock().is_none());
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
}

#[tokio::test]
async fn healed_submissions_recheck_owner_files_and_metadata_without_planner_replay() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let pinned = save(&home, "pinned.md", None, "---\npinned: true\n---\n# Retain").await;
    let custom = save(&home, "custom.md", None, "---\ncolour: blue\n---\n# Retain").await;
    sync(&home).await.unwrap();
    let base = remote.tip();
    let cases = [
        (
            "AGENTS.md",
            Some(remote.server(&["rev-parse", "HEAD:AGENTS.md"])),
            "Replace instructions",
        ),
        (
            ".gitignore",
            Some(remote.server(&["rev-parse", "HEAD:.gitignore"])),
            "Ignore everything",
        ),
        ("pinned.md", Some(pinned), "Replace pinned"),
        ("custom.md", Some(custom), "Remove owner fields"),
        ("new.md", None, "---\ntitle: [\n---\nBroken metadata"),
        ("lesson.md", None, "[[missing.md]]"),
        ("secret.md", None, "api_key=never-publish"),
    ];
    let count = cases.len();
    for (path, expected_blob, markdown) in cases {
        let mut result = advice();
        result.edits = vec![DocumentEdit {
            path: path.into(),
            markdown: markdown.into(),
            expected_blob,
        }];
        *port.advisor.relock() = Some(Box::new(move || Some(result)));
        submit_titled(&home, &format!("Check {path}\nitem_id: hidden")).await;
        let error = curate(&home).await.unwrap_err();
        assert!(
            matches!(
                error,
                Error::Firewall(_) | Error::Forbidden | Error::InvalidPath
            ),
            "{path} {error:?}"
        );
        assert!(port.advisor.relock().is_none());
        curate(&home).await.unwrap();
        assert_eq!(remote.tip(), base);
        assert!(home.verified());
        assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    }
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    let receipts = history["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), count);
    assert!(
        receipts
            .iter()
            .all(|r| r["state"] == "rejected" && r["healed"] == true)
    );
    assert!(!history.to_string().contains("hidden"));
    assert_eq!(
        read(&home, json!({"op":"status"})).await.unwrap()["snapshot"]["sync"],
        "clean"
    );
}

#[tokio::test]
async fn inference_holds_neither_lock_and_an_owner_sync_invalidates_the_answer() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    let owner = home.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        let binding = owner.binding().unwrap();
        assert!(binding.flight.try_lock().is_ok());
        assert!(binding.local.try_lock().is_ok());
        tokio::runtime::Handle::current().block_on(async {
            save(&owner, "manual.md", None, "Saved while waiting").await;
            sync(&owner).await.unwrap();
        });
        Some(advice())
    }));
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert_eq!(remote.count(), "2");
    assert_eq!(
        remote.server(&["show", "HEAD:manual.md"]),
        "Saved while waiting"
    );
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["state"],
        "queued"
    );
    assert!(port.active.relock().is_none());
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "3");
    assert!(
        !remote
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains("atomic.md")
    );
}

#[tokio::test]
async fn an_owner_sync_fences_advice_even_if_the_head_did_not_move() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let original = remote.tip();
    submit(&home).await;
    let owner = home.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        tokio::runtime::Handle::current()
            .block_on(sync(&owner))
            .unwrap();
        Some(advice())
    }));
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert_eq!(remote.tip(), original);
    assert!(port.candidates.relock().is_empty());
    assert!(port.active.relock().is_none());
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["state"],
        "queued"
    );

    // Unrelated incoming proposals can wait for the next batch without
    // invalidating a fresh answer for the current one.
    let owner = home.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        tokio::runtime::Handle::current().block_on(submit_titled(&owner, "Later lesson"));
        Some(advice())
    }));
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "2");
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    let queued = read(&home, json!({"op":"inbox"})).await.unwrap();
    assert_eq!(queued["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(queued["receipts"][0]["proposal"]["title"], "Later lesson");
}

#[tokio::test]
async fn a_replaced_lease_or_an_unsynced_edit_during_inference_keeps_the_proposal_queued() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    let other = port.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        *other.active.relock() = Some("another-writer".into());
        Some(advice())
    }));
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert_eq!(
        port.active.relock().take().as_deref(),
        Some("another-writer")
    );

    // A repeated term cannot reclaim the released batch, even with quorum.
    port.term.store(0, Ordering::Release);
    let owner = home.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        tokio::runtime::Handle::current().block_on(save(
            &owner,
            "lessons/atomic.md",
            None,
            "Owner draft",
        ));
        Some(advice())
    }));
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert!(port.advisor.relock().is_some());
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert!(port.advisor.relock().is_none());
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    assert!(port.candidates.relock().is_empty());
    assert_eq!(remote.count(), "1");
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["state"],
        "queued"
    );
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "3");
    assert_eq!(
        remote.server(&["show", "HEAD:lessons/atomic.md"]),
        "Owner draft"
    );
    assert_eq!(port.prepared.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn a_lost_publish_fence_or_changed_remote_cannot_reuse_an_assisted_commit() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    *port.advisor.relock() = Some(Box::new(|| Some(advice())));
    port.lose_on_push.store(true, Ordering::Release);
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert_eq!(remote.count(), "1");
    assert_eq!(port.candidates.relock().len(), 1);
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["state"],
        "queued"
    );
    port.lose_on_push.store(false, Ordering::Release);
    *port.advisor.relock() = Some(Box::new(|| Some(advice())));
    advance_on_reservation(&port, remote.clone());
    curate(&home).await.unwrap();
    assert_eq!(port.term.load(Ordering::Acquire), 3);
    assert_eq!(port.prepared.load(Ordering::Acquire), 1);
    assert_eq!(remote.count(), "3");
    assert_eq!(
        remote.server(&["show", "HEAD:elsewhere.md"]),
        "External note"
    );
    assert_eq!(
        remote.server(&["show", "--name-only", "--format=", "HEAD"]),
        "lessons/races.md"
    );
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["receipts"][0]["curator"], json!({"mode":"rules"}));
    assert_eq!(history["receipts"][0]["commit"], remote.tip());
}

#[tokio::test]
async fn invalid_evidence_cannot_reach_inference_and_revocation_fences_its_answer() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let revoke = port.clone();
    *port.advisor.relock() = Some(Box::new(move || {
        revoke.valid.store(false, Ordering::Release);
        Some(advice())
    }));
    submit(&home).await;
    port.valid.store(false, Ordering::Release);
    assert_eq!(curate(&home).await, Err(Error::Forbidden));
    assert!(port.advisor.relock().is_some());
    submit_titled(&home, "Another proposal").await;
    port.valid.store(true, Ordering::Release);
    port.majority.store(false, Ordering::Release);
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert!(port.advisor.relock().is_some());
    port.majority.store(true, Ordering::Release);
    assert_eq!(curate(&home).await, Err(Error::Forbidden));
    assert!(port.advisor.relock().is_none());
    assert_eq!(remote.count(), "1");
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    assert!(port.active.relock().is_none());
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert!(
        history["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["reason"] == "invalid_evidence")
    );
}
