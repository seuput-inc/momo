use super::super::tests::Fixture;
use super::*;
use momo_services::home_repo::curator::{Kind, Proposal};

fn recovery() -> Proposal {
    Proposal {
        kind: Kind::Lesson,
        title: "Rebuild the Parcel cache after parser changes".into(),
        problem: "Parcel parser cache verification failed".into(),
        resolution: "Refresh the Parcel cache before checking the parser.".into(),
        evidence: vec!["Native check passed after the edit".into()],
        applies_to: vec![],
        suggested_links: vec![],
    }
}

#[tokio::test]
async fn gaps_keep_counts_only_and_replay_real_published_recoveries_without_extra_searches() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let task = "private-test-query parcel parser";
    ctx.note_search(task, &[]).await;
    ctx.note_search(&task.to_uppercase(), &[]).await;
    ctx.note_correction(task).await;
    ctx.note_outcome(task, false, false).await;
    ctx.note_outcome(task, false, false).await;
    ctx.note_outcome(task, true, false).await;
    assert!(ctx.priority(task).await);
    let key = ctx.verified_recovery(task, recovery()).await.unwrap();
    assert_eq!(key, ctx.verified_recovery(task, recovery()).await.unwrap());
    assert!(!ctx.priority(task).await);
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let state = ctx
        .signals(|s| (serde_json::to_string(s).unwrap(), false))
        .await
        .unwrap();
    assert!(!state.contains("private-test-query"));
    assert!(!state.contains("parser"));
    let results = ctx.insights().await.unwrap();
    let gap = &results["gaps"][0];
    assert_eq!(gap["misses"], 2);
    assert_eq!(gap["repeats"], 1);
    assert_eq!(gap["corrections"], 1);
    assert_eq!(gap["resolved"], 1);
    assert_eq!(results["firstPassRate"], 0.0);
    assert_eq!(results["repeatFailureRate"], 0.5);
    assert_eq!(results["evaluated"], 1);
    assert_eq!(results["top3Hits"], 1);
    assert_eq!(results["leaks"], 0);
    assert_eq!(ctx.insights().await.unwrap(), results);
    let history = fixture.read(json!({"op":"history"})).await.unwrap();
    assert_eq!(history["commits"].as_array().unwrap().len(), 2);
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    assert_eq!(
        fixture.read(json!({"op":"history"})).await.unwrap(),
        history
    );
}

#[tokio::test]
async fn a_file_changed_while_queued_is_demoted_even_on_the_first_lookup() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let code = ctx.cwd.join("parser.rs");
    std::fs::write(&code, "fn parser() -> usize { 1 }").unwrap();
    let mut proposal = recovery();
    proposal.applies_to.push("file:parser.rs".into());
    ctx.verified_recovery("Parcel cache", proposal.clone())
        .await
        .unwrap();
    std::fs::write(&code, "fn parser() -> usize { 2 }").unwrap();
    ctx.verified_recovery("Parcel cache", proposal)
        .await
        .unwrap();
    fixture
        .save("lessons/stable.md", "# Parcel cache\nRestart Parcel.")
        .await;
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let hits = jit::evaluate(&ctx, "Parcel cache").await.unwrap();
    assert_eq!(hits["hits"][0]["path"], "lessons/stable.md", "{hits}");
    assert_eq!(hits["hits"][1]["needsRevalidation"], true, "{hits}");
    assert_eq!(ctx.insights().await.unwrap()["top3Hits"], 1);
}

#[tokio::test]
async fn only_a_delivered_unchanged_reference_can_recover_after_a_code_change() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let code = ctx.cwd.join("parser.rs");
    let path = "lessons/rerun.md";
    let changed = "lessons/changed.md";
    std::fs::write(&code, "fn parse_cache() -> usize { 1 }").unwrap();
    fixture.save(path,"---\napplies_to: [\"file:parser.rs\", \"symbol:parse_cache\"]\n---\n# Parcel cache\n\nReset the Parcel cache.").await;
    let scopes = vec!["file:parser.rs".into(), "symbol:parse_cache".into()];
    assert!(!ctx.decayed(path, &scopes).await);
    assert!(!ctx.decayed(changed, &scopes[1..]).await);
    std::fs::write(&code, "fn parse_cache() -> usize { 2 }").unwrap();
    assert!(ctx.decayed(path, &scopes).await);
    assert!(ctx.decayed(changed, &scopes[1..]).await);
    let result = jit::search(&ctx, "Parcel cache", 3, true).await.unwrap();
    let hit = &result["hits"][0];
    assert_eq!(hit["needsRevalidation"], true);
    ctx.note_outcome("Parcel cache", true, false).await;
    assert!(ctx.decayed(path, &scopes).await);
    ctx.delivered(&[hit["revision"].as_str().unwrap().to_owned()]);
    ctx.note_outcome("Parcel cache", true, false).await;
    assert!(!ctx.decayed(path, &scopes).await);
    let current = jit::search(&ctx, "Parcel cache", 3, true).await.unwrap();
    let hit = &current["hits"][0];
    assert!(hit["needsRevalidation"].is_null());
    assert!(
        hit["reason"]
            .as_array()
            .unwrap()
            .iter()
            .any(|reason| reason == "verified")
    );
    std::fs::write(&code, "fn renamed() -> usize { 2 }").unwrap();
    assert!(ctx.decayed(path, &scopes).await);
    assert!(ctx.decayed(changed, &scopes[1..]).await);
}

#[test]
fn local_references_never_follow_a_link_or_an_outside_file() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = root.path().join("other.rs");
    std::fs::write(&file, "fn example() {}").unwrap();
    for scope in [
        "file:../other.rs",
        "file:.private.rs",
        "file:/other.rs",
        "file:other.env",
    ] {
        assert!(changes::fingerprint(&project, &[scope.into()]).is_none());
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(file, project.join("link.rs")).unwrap();
        assert!(changes::fingerprint(&project, &["file:link.rs".into()]).is_none());
    }
}
