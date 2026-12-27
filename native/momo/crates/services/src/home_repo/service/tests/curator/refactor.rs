use super::*;
use crate::home_repo::inbox::LAST_REFACTOR;

const QUIET: u64 = 16 * 60_000;

async fn refactor(home: &Arc<HomeRepo>) -> Result<Value> {
    manage(home, json!({"op":"runRefactor"})).await
}

async fn health(home: &Arc<HomeRepo>) -> Value {
    read(home, json!({"op":"health"})).await.unwrap()
}

async fn poll(home: &Arc<HomeRepo>) {
    let home = home.clone();
    tokio::task::spawn_blocking(move || home.sync_background())
        .await
        .unwrap()
        .unwrap();
}

fn already_idle(home: &HomeRepo, head: &str) {
    home.binding().unwrap().local.relock().idle = Some((head.into(), wall_ms() - QUIET));
}

#[tokio::test]
async fn local_health_uses_the_current_revision_and_does_not_require_a_network_or_journal_write() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    save(&home, "book.md", None, "# Notes\n[[Does not exist]]\n").await;
    sync(&home).await.unwrap();
    let binding = home.binding().unwrap();
    let access: Authority = Arc::new(|| true);
    let revision = home.tool_revision(&binding.id, &access).unwrap();
    assert_eq!(
        home.agent_code_drift(&binding.id, revision + 1, "book.md", true, &access),
        Err(Error::RevisionConflict)
    );
    assert_eq!(health(&home).await["staleDocs"], 0);
    let generation = || binding.snapshot().unwrap()["generation"].as_u64().unwrap();
    let initial = generation();
    home.agent_code_drift(&binding.id, revision, "book.md", true, &access)
        .unwrap();
    assert_eq!(generation(), initial + 1);
    home.agent_code_drift(&binding.id, revision, "book.md", true, &access)
        .unwrap();
    assert_eq!(generation(), initial + 1);
    let mut rejected = proposal();
    rejected.proposal.resolution = "password: example".into();
    assert_eq!(
        home.propose(rejected, access.clone()).await,
        Err(Error::SecretDetected)
    );
    submit(&home).await;
    let head = remote.tip();
    remote.offline.store(true, Ordering::Release);
    binding.local.relock().inbox.set_read_only(true);
    let report = health(&home).await;
    assert_eq!(report["op"], "health");
    assert_eq!(report["pending"], 1);
    assert_eq!(report["quarantined"], 1);
    assert_eq!(report["brokenLinks"], 1);
    assert_eq!(report["samples"]["brokenLinks"], json!(["book.md"]));
    assert_eq!(report["staleDocs"], 1);
    assert!(!report.to_string().contains("password"));
    assert!(!report.to_string().contains("Does not exist"));
    assert!(read(&home, json!({"op":"runRefactor"})).await.is_err());
    assert_eq!(
        home.request(
            Channel::Manage,
            json!({"op":"runRefactor"}),
            Arc::new(|| false),
            None
        )
        .await,
        Err(Error::Forbidden)
    );
    assert_eq!(remote.tip(), head);
}

#[tokio::test]
async fn rules_preserve_pins_and_custom_yaml_and_undo_restores_the_exact_tree() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    for (path, text) in [
        (
            "lessons/a.md",
            "---\ncustom: left # intact\n---\n# Backups\nKeep copies safe.\n",
        ),
        (
            "lessons/b.md",
            "---\ncustom: [right, intact]\n---\n# Backups\nKeep copies safe.\n",
        ),
        (
            "lessons/pin.md",
            "---\npinned: true\n---\n# Backups\nKeep copies safe.\n",
        ),
        (
            "decisions/old.md",
            "# Earlier policy\nKeep the original rule.\n",
        ),
        (
            "decisions/new.md",
            "---\nsupersedes: old.md\n---\n# Current policy\n",
        ),
        (
            "notes/aged.md",
            "---\nupdated: 2000-01-01\n---\n# An old but valid rule\n",
        ),
        (
            "notes/source.md",
            "# Restore\nRead the Database recovery guide before starting.\n",
        ),
        ("notes/target.md", "# Database recovery guide\n"),
    ] {
        save(&home, path, None, text).await;
    }
    sync(&home).await.unwrap();
    submit(&home).await;
    let original = remote.server(&["rev-parse", "HEAD^{tree}"]);
    assert_eq!(health(&home).await["staleDocs"], 2);
    port.lose_ack.store(true, Ordering::Release);
    let reply = refactor(&home).await.unwrap();
    assert_eq!(reply["refactored"], 3);
    assert_eq!(reply["snapshot"]["pendingProposals"], 1);
    let oid = remote.tip();
    assert_eq!(remote.count(), "3");
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    assert_eq!(port.acknowledged.load(Ordering::Acquire), 0);
    let show = |path: &str| remote.server(&["show", &format!("HEAD:{path}")]);
    assert!(show("lessons/a.md").contains("custom: left # intact"));
    assert!(show("lessons/a.md").contains("supersedes: b.md"));
    let copy = show("lessons/b.md");
    for part in [
        "status: superseded",
        "superseded_by: a.md",
        "custom: [right, intact]",
        "Keep copies safe.",
        "[[lessons/a.md]]",
    ] {
        assert!(copy.contains(part), "{copy}");
    }
    assert!(show("decisions/old.md").contains("superseded_by: new.md"));
    assert!(show("notes/source.md").contains("[[notes/target.md]]"));
    assert_eq!(
        remote.server(&["diff", "--name-only", "HEAD^", "HEAD"]),
        "decisions/old.md\nlessons/a.md\nlessons/b.md\nnotes/source.md"
    );
    assert_eq!(
        remote.server(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(health(&home).await["staleDocs"], 1);
    port.lose_ack.store(false, Ordering::Release);
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 0);
    assert_eq!(port.acknowledged.load(Ordering::Acquire), 1);
    assert_eq!(remote.tip(), oid);
    drop(home);
    let home = remote.restarted("a").await;
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(
        history["refactors"],
        json!([{"commit":oid,"curator":{"mode":"rules"}}])
    );
    assert_eq!(history["receipts"], json!([]));
    manage(&home, json!({"op":"revert","oid":oid,"expectedHead":oid}))
        .await
        .unwrap();
    assert_eq!(remote.server(&["rev-parse", "HEAD^{tree}"]), original);
    assert_eq!(
        home.binding()
            .unwrap()
            .local
            .relock()
            .inbox
            .get::<(u64, String)>(LAST_REFACTOR)
            .unwrap()
            .unwrap()
            .1,
        remote.tip()
    );
}

fn approval() -> RefactorAdvice {
    RefactorAdvice {
        model: "Alternate".into(),
        merge: vec![0],
    }
}

#[tokio::test]
async fn similar_pages_require_a_live_quorum_and_fresh_bounded_advice_with_no_yaml_or_paths() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    save(&home, "alpha.md", None, "---\ncustom: private-note\n---\n# Build guide\nRefresh the dependency cache before packaging the renderer.").await;
    save(
        &home,
        "beta.md",
        None,
        "# Build Guide\nRefresh the renderer dependency cache before packaging.",
    )
    .await;
    sync(&home).await.unwrap();
    let head = remote.tip();
    assert_eq!(health(&home).await["duplicateCandidates"], 1);
    // A local turn started while the model was thinking. Leave the pair
    // alone and don't ask again for the same head on the next idle poll.
    let activity = port.clone();
    port.idle_ms.store(QUIET, Ordering::Release);
    *port.refactor_advisor.relock() = Some(Box::new(move |_| {
        activity.idle_ms.store(0, Ordering::Release);
        Ok(approval())
    }));
    already_idle(&home, &head);
    poll(&home).await;
    assert!(port.refactor_advisor.relock().is_none());
    assert_eq!(remote.tip(), head);
    port.idle_ms.store(QUIET, Ordering::Release);
    already_idle(&home, &head);
    *port.refactor_advisor.relock() = Some(Box::new(|_| panic!("duplicate idle inference")));
    poll(&home).await;
    assert!(port.refactor_advisor.relock().take().is_some());
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 0);
    port.majority.store(false, Ordering::Release);
    let owner = home.clone();
    *port.refactor_advisor.relock() = Some(Box::new(move |pairs| {
        assert_eq!(pairs.len(), 1);
        let request = serde_json::to_string(pairs).unwrap();
        assert!(!request.contains(".md"));
        assert!(!request.contains("private-note"));
        tokio::runtime::Handle::current()
            .block_on(sync(&owner))
            .unwrap();
        Ok(approval())
    }));
    assert_eq!(refactor(&home).await, Err(Error::CuratorBusy));
    assert!(port.refactor_advisor.relock().is_some());
    port.majority.store(true, Ordering::Release);
    assert_eq!(refactor(&home).await, Err(Error::CuratorBusy));
    assert!(port.refactor_advisor.relock().is_none());
    *port.refactor_advisor.relock() = Some(Box::new(|_| {
        Ok(RefactorAdvice {
            merge: vec![0, 0],
            ..approval()
        })
    }));
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 0);
    assert_eq!(remote.tip(), head);
    *port.refactor_advisor.relock() = Some(Box::new(|_| Ok(approval())));
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 1);
    let oid = remote.tip();
    let target = remote.server(&["show", "HEAD:alpha.md"]);
    assert!(target.contains("## Sources"));
    assert!(target.contains("[[beta.md]]"));
    assert!(target.contains("custom: private-note"));
    assert!(
        remote
            .server(&["show", "HEAD:beta.md"])
            .contains("status: superseded")
    );
    assert!(!remote.server(&["show", "HEAD"]).contains("Alternate"));
    assert_eq!(
        read(&home, json!({"op":"learning"})).await.unwrap()["refactors"],
        json!([{"commit":oid,"curator":{"mode":"ai","model":"Alternate"}}])
    );
    assert!(port.active.relock().is_none());
}

#[tokio::test]
async fn unsafe_edits_are_skipped_and_failed_advice_leaves_only_mechanical_changes() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    for (path, body) in [
        (
            "alpha.md",
            "# Build guide\nRefresh the dependency cache before packaging the renderer.",
        ),
        (
            "beta.md",
            "# Build Guide\nRefresh the renderer dependency cache before packaging.",
        ),
        (
            "broken.md",
            "Read Database recovery guide.\n\n~~~md\n## Related\n~~~\n",
        ),
        ("guide.md", "# Database recovery guide\n"),
        ("owner.md", "Read Strict formatting rules.\r\n"),
        ("rules.md", "# Strict formatting rules\n"),
    ] {
        save(&home, path, None, body).await;
    }
    *port.refactor_advisor.relock() = Some(Box::new(|_| Err(Error::Offline)));
    let reply = refactor(&home).await.unwrap();
    assert_eq!(reply["refactored"], 1);
    assert_eq!(reply["snapshot"]["sync"], "clean");
    assert!(port.refactor_advisor.relock().is_none());
    assert_eq!(
        remote.server(&["diff", "--name-only", "HEAD^", "HEAD"]),
        "owner.md"
    );
    assert_eq!(
        remote.server(&["show", "HEAD:owner.md"]),
        "Read Strict formatting rules.\r\n\r\n## Related\r\n\r\n- [[rules.md]]"
    );
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["refactors"][0]["curator"], json!({"mode":"rules"}));
    assert_eq!(health(&home).await["duplicateCandidates"], 1);
}

#[tokio::test]
async fn idle_pass_waits_for_a_quiet_changed_head_and_a_persistent_cooldown_and_limits_the_batch() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    for n in 0..6 {
        save(
            &home,
            &format!("guide-{n}.md"),
            None,
            &format!("# Recovery guide {n}\n"),
        )
        .await;
        save(
            &home,
            &format!("note-{n}.md"),
            None,
            &format!("# Note {n}\nRead Recovery guide {n} first.\n"),
        )
        .await;
    }
    sync(&home).await.unwrap();
    let head = remote.tip();
    already_idle(&home, &head);
    poll(&home).await;
    assert!(home.binding().unwrap().local.relock().idle.is_none());
    // Even a stable repository and quiet agent queue must respect recent
    // keyboard or mouse input on the host.
    port.idle_ms.store(14 * 60_000, Ordering::Release);
    already_idle(&home, &head);
    poll(&home).await;
    assert_eq!(port.term.load(Ordering::Acquire), 0);
    port.idle_ms.store(QUIET, Ordering::Release);
    already_idle(&home, "previous");
    poll(&home).await;
    assert_eq!(
        home.binding()
            .unwrap()
            .local
            .relock()
            .idle
            .as_ref()
            .unwrap()
            .0,
        head
    );
    already_idle(&home, &head);
    home.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .put(LAST_REFACTOR, &(wall_ms(), "previous"))
        .unwrap();
    poll(&home).await;
    assert_eq!(remote.tip(), head);
    home.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .put(LAST_REFACTOR, &(0, &head))
        .unwrap();
    poll(&home).await;
    assert_eq!(port.term.load(Ordering::Acquire), 0);
    home.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .put(LAST_REFACTOR, &(0, "previous"))
        .unwrap();
    // An input event while recording the candidate stops even a rules-only
    // commit. A later idle window can still apply it without spending tokens.
    let activity = port.clone();
    *port.advance.relock() = Some(Box::new(move || {
        activity.idle_ms.store(0, Ordering::Release);
    }));
    let run = home.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || run.sync_background())
            .await
            .unwrap(),
        Err(Error::CuratorBusy)
    );
    assert_eq!(remote.tip(), head);
    assert!(port.active.relock().is_none());
    port.idle_ms.store(QUIET, Ordering::Release);
    already_idle(&home, &head);
    poll(&home).await;
    assert_eq!(
        remote
            .server(&["diff", "--name-only", "HEAD^", "HEAD"])
            .lines()
            .count(),
        5
    );
    let changed = remote.tip();
    assert_ne!(changed, head);
    drop(home);
    let home = remote.restarted("a").await;
    home.register_curator(port.clone()).unwrap();
    already_idle(&home, &changed);
    poll(&home).await;
    assert_eq!(remote.tip(), changed);
    port.lose_on_push.store(true, Ordering::Release);
    assert_eq!(refactor(&home).await, Err(Error::CuratorBusy));
    assert!(port.active.relock().is_none());
    assert_eq!(remote.tip(), changed);
    port.lose_on_push.store(false, Ordering::Release);
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 1);
    assert_eq!(refactor(&home).await.unwrap()["refactored"], 0);
}
