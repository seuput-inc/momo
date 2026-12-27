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
async fn automation_counts_only_active_skills_and_references_delivered_to_the_bound_repository() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    for (path, body) in [
        ("skills/parcel.md", "# Parcel parser"),
        ("skills/formatter/SKILL.md", "# Format sources"),
        ("skills/old.md", "---\nstatus: archived\n---\n# Old"),
        ("skills/invalid.md", "---\npinned: maybe\n---\n# Incomplete"),
        (
            "lessons/rebuild.md",
            "# Parcel parser\n\nRebuild the cache.",
        ),
    ] {
        fixture.save(path, body).await;
    }
    let status = async || {
        fixture.read(json!({"op":"status"})).await.unwrap()["snapshot"]["automation"].clone()
    };
    assert_eq!(status().await["autoSkills"], 2);
    let page = jit::search(&ctx, "Parcel parser", 3, false).await.unwrap();
    assert_eq!(page["hasHits"], true);
    assert_eq!(status().await["jitHits"], 0);

    let mut stale = ctx.clone();
    stale.binding = "unrelated".into();
    stale.note_jit(3).await;
    stale = ctx.clone();
    stale.access = std::sync::Arc::new(|| false);
    stale.note_jit(3).await;
    assert_eq!(status().await["jitHits"], 0);

    ctx.note_jit(2).await;
    let automation = status().await;
    assert_eq!(automation["jitHits"], 2);
    assert!(automation["curatorDevice"].is_null());
    assert!(!automation.to_string().contains("Parcel"));
    assert!(!automation.to_string().contains("skills/"));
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
    let key = ctx
        .verified_recovery(task, recovery(), "run")
        .await
        .unwrap();
    assert_eq!(
        key,
        ctx.verified_recovery(task, recovery(), "run")
            .await
            .unwrap()
    );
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
async fn replay_finds_a_verified_case_grouped_under_another_lessons_path() {
    use super::super::documents;
    use momo_services::home_repo::Channel;

    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    ctx.verified_recovery("Parcel cache", recovery(), "run")
        .await
        .unwrap();
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    let variant: Proposal =
        serde_json::from_value(history["receipts"][0]["proposal"].clone()).unwrap();
    let initial_path = documents::learned_path(&variant).unwrap();
    let initial = fixture
        .read(json!({"op":"document","path":initial_path}))
        .await
        .unwrap();
    // Model a reorganization after publication using the real grouped planner.
    // The receipt keeps the original case, while the first source sets the file name.
    let mut first = variant.clone();
    first.title = "Reset the Parcel parser".into();
    first.resolution = "Rebuild the Parcel cache before running parser checks.".into();
    let home = fixture.home.clone();
    let grouped = tokio::task::spawn_blocking(move || {
        let (_, _, access) = home.agent_binding().unwrap();
        let inputs = [first, variant].map(|proposal| Submission {
            proposal,
            source: "fixture".into(),
            proof: "checked".into(),
        });
        let plan = documents::advise(&home, access, &inputs, |_| {
            let answer = json!({"groups":[{"sources":[0,1],"summary":"Refresh Parcel.","points":[],"links":[]}]});
            Some(("Fixture".into(), answer.to_string()))
        }).unwrap();
        plan.edits.into_iter().find(|edit| edit.path.starts_with("lessons/")).unwrap()
    }).await.unwrap();
    assert_ne!(grouped.path, initial_path);
    let save = async |request| {
        fixture
            .home
            .request(Channel::Save, request, ctx.access.clone(), None)
            .await
            .unwrap()
    };
    // The original file name cannot stand in for a solution the owner removed.
    let changed = save(json!({
        "opId":"replace-original","path":initial_path,"expectedBlob":initial["blob"],
        "markdown":initial["markdown"].as_str().unwrap().replace(&recovery().resolution, "Try a different resolution.")
    })).await;
    let ranked = jit::evaluate(&ctx, "Parcel parser cache").await.unwrap();
    assert_eq!(ranked["hits"][0]["path"], initial_path);
    assert_eq!(ctx.insights().await.unwrap()["top3Hits"], 0);
    let saved = save(json!({
        "opId":"group","path":grouped.path,"renameFrom":initial_path,
        "expectedBlob":changed["blob"],"markdown":grouped.markdown
    }))
    .await;
    let ranked = jit::evaluate(&ctx, "Parcel parser cache").await.unwrap();
    assert_eq!(ranked["hits"][0]["path"], grouped.path);
    let report = ctx.insights().await.unwrap();
    assert_eq!(report["evaluated"], 1);
    assert_eq!(report["top3Hits"], 1, "{report}");
    // The same heading and problem without the verified fix cannot count.
    let edited = grouped
        .markdown
        .replace(&recovery().resolution, "Try a different resolution.");
    assert_ne!(edited, grouped.markdown);
    save(json!({"opId":"replace","path":grouped.path,"expectedBlob":saved["blob"],"markdown":edited})).await;
    assert_eq!(ctx.insights().await.unwrap()["top3Hits"], 0);
}

#[tokio::test]
async fn a_file_changed_while_queued_is_demoted_even_on_the_first_lookup() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let code = ctx.cwd.join("parser.rs");
    std::fs::write(&code, "fn parser() -> usize { 1 }").unwrap();
    let mut proposal = recovery();
    proposal.applies_to.push("file:parser.rs".into());
    ctx.verified_recovery("Parcel cache", proposal.clone(), "run")
        .await
        .unwrap();
    std::fs::write(&code, "fn parser() -> usize { 2 }").unwrap();
    ctx.verified_recovery("Parcel cache", proposal, "run")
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
    let original = "fn parse_cache() -> usize { 1 }";
    let revised = "fn parse_cache() -> usize { 2 }";
    let health = async || fixture.read(json!({"op":"health"})).await.unwrap();
    std::fs::write(&code, original).unwrap();
    fixture.save(path,"---\napplies_to: [\"file:parser.rs\", \"symbol:parse_cache\"]\n---\n# Parcel cache\n\nReset the Parcel cache.").await;
    let scopes = vec!["file:parser.rs".into(), "symbol:parse_cache".into()];
    assert!(!ctx.decayed(path, &scopes).await);
    assert!(!ctx.decayed(changed, &scopes[1..]).await);
    assert_eq!(health().await["staleDocs"], 0);
    std::fs::write(&code, revised).unwrap();
    assert!(ctx.decayed(path, &scopes).await);
    assert!(ctx.decayed(changed, &scopes[1..]).await);
    let stale = health().await;
    assert_eq!(stale["staleDocs"], 1);
    assert_eq!(stale["samples"]["staleDocs"], json!([path]));
    assert!(!stale.to_string().contains("parser.rs"));
    std::fs::write(&code, original).unwrap();
    assert!(!ctx.decayed(path, &scopes).await);
    assert_eq!(health().await["staleDocs"], 0);
    std::fs::write(&code, revised).unwrap();
    let result = jit::search(&ctx, "Parcel cache", 3, true).await.unwrap();
    let hit = &result["hits"][0];
    assert_eq!(hit["needsRevalidation"], true);
    ctx.note_outcome("Parcel cache", true, false).await;
    assert!(ctx.decayed(path, &scopes).await);
    assert_eq!(health().await["staleDocs"], 1);
    ctx.delivered(&[hit["revision"].as_str().unwrap().to_owned()]);
    ctx.note_outcome("Parcel cache", true, false).await;
    assert_eq!(health().await["staleDocs"], 0);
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
    assert_eq!(health().await["staleDocs"], 0);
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
