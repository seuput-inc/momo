use super::*;

fn group(sources: &[u64]) -> Value {
    json!({"sources":sources,"summary":"Verify assets before publishing.",
        "points":["Refresh the manifest","Check the artifact"],"links":[],"mergeInto":null,"supersedes":null})
}

#[tokio::test]
async fn the_adviser_receives_the_distilled_korean_case_and_no_report_or_proof() {
    let fixture = with_adviser(Some(|input| {
        let case = &input["proposals"][0];
        assert!(
            case["problem"]
                .as_str()
                .unwrap()
                .contains("정렬 순서가 달라졌습니다")
        );
        assert!(case["resolution"].as_str().unwrap().contains("고유 키"));
        assert_eq!(
            case["reportedCoverage"],
            "동시 입력과 페이지 이동 회귀 테스트"
        );
        for private in [
            "private-chat",
            "test-worker",
            "cargo test",
            "source",
            "proof",
            "커밋",
            "session",
        ] {
            assert!(!input.to_string().contains(private), "{input}");
        }
        let mut advice = group(&[0]);
        advice["summary"] = json!("시각이 같을 때에도 페이지 사이에 순서를 유지합니다.");
        advice["points"] = json!(["같은 시각의 항목은 고유 키로 정렬합니다."]);
        json!({"groups":[advice]})
    }))
    .await;
    let mut p = proposal(Kind::Lesson, "Search");
    let text = "private-chat\n| 구분 | 내용 |\n|---|---|\n| 문제 | 검색 결과에 중복 항목이 노출됩니다. |\n| 원인 | 페이지 경계에서 정렬 순서가 달라졌습니다. |\n| 해결 | 동일한 시각에는 고유 키로 순서를 고정했습니다. |\n| 검증 | 동시 입력과 페이지 이동 회귀 테스트 통과 |\n| 커밋 | test-worker |\nResult: ok";
    let (mut case, _) =
        crate::agentctl::service::work::skills::checked_report(text, false, false).unwrap();
    case.applies_to = p.proposal.applies_to;
    case.evidence.push("cargo test".into());
    p.proposal = case;
    fixture.home.propose(p, Arc::new(|| true)).await.unwrap();
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let log = fixture.server(&["log", "--all", "-p"]);
    assert!(
        log.contains("페이지 사이에 순서를 유지합니다") && log.contains("고유 키"),
        "{log}"
    );
    assert!(!log.contains("private-chat") && !log.contains("test-worker"));
}

#[tokio::test]
async fn only_the_locally_repaired_solution_reaches_the_model_and_git() {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let f = with_adviser(Some(|input| {
        CALLS.fetch_add(1, Ordering::SeqCst);
        let items = input["proposals"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0]["resolution"],
            "Refresh <home>/src/cache before rebuilding."
        );
        let sent = input.to_string();
        for marker in [
            "test-account",
            "discard-me",
            "PRIVATE KEY",
            "sessionId",
            "sk-",
        ] {
            assert!(!sent.contains(marker));
        }
        json!({"groups":[group(&[0])]})
    }))
    .await;
    let private = "sk-synthetic-discard-me-123456789\n-----BEGIN PRIVATE KEY-----\ndiscard-me-material\n-----END PRIVATE KEY-----\nsessionId: discard-me-session";
    let mut item = proposal(Kind::Lesson, "Recover the cache");
    item.proposal.resolution = private.into();
    for _ in 0..2 {
        assert_eq!(
            f.home.propose(item.clone(), Arc::new(|| true)).await,
            Err(Error::SecretDetected)
        );
        f.publish_due().await;
    }
    assert_eq!(CALLS.load(Ordering::SeqCst), 0);
    let rejected = f.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(rejected["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(rejected["receipts"][0]["state"], "rejected");
    assert!(!rejected.to_string().contains("discard-me"));

    item.proposal
        .problem
        .push_str("\nCopied value: discard-me-repeat");
    item.proposal.resolution = format!(
        "api_key=discard-me-repeat\n{private}\nRefresh /Users/test-account/src/cache before rebuilding."
    );
    item.proposal.suggested_links = vec!["../outside.md".into()];
    f.home
        .propose(item.clone(), Arc::new(|| true))
        .await
        .unwrap();
    let queued = f.read(json!({"op":"inbox"})).await.unwrap();
    assert_eq!(queued["receipts"][0]["healed"], true);
    assert_eq!(
        queued["receipts"][0]["proposal"]["suggestedLinks"],
        json!([])
    );
    assert!(!queued.to_string().contains("discard-me"));
    f.publish_due().await;
    f.home.propose(item, Arc::new(|| true)).await.unwrap();
    f.publish_due().await;
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    let history = f.read(json!({"op":"learning"})).await.unwrap();
    let applied = history["receipts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["state"] == "published")
        .unwrap();
    assert_eq!(applied["healed"], true);
    assert_eq!(applied["curator"]["mode"], "ai");
    let published = f.server(&["log", "--all", "-p"]);
    assert!(published.contains("before rebuilding."));
    for marker in [
        "discard-me",
        "test-account",
        "PRIVATE KEY",
        "sessionId",
        "healed",
        "outside.md",
    ] {
        assert!(!published.contains(marker));
    }
}

#[tokio::test]
async fn a_failed_repair_is_terminal_and_never_poisons_the_next_batch() {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    let f = with_adviser(Some(|_| {
        CALLS.fetch_add(1, Ordering::SeqCst);
        let mut unsafe_group = group(&[0]);
        unsafe_group["summary"] = json!("password: discard-this-answer");
        json!({"groups":[unsafe_group]})
    }))
    .await;
    let mut item = proposal(Kind::Lesson, "Bad answer");
    item.proposal.problem.push_str("\nagent_id: local-only");
    let earlier = f.server(&["rev-parse", "HEAD"]);
    f.home
        .propose(item.clone(), Arc::new(|| true))
        .await
        .unwrap();
    assert_eq!(
        f.manage(json!({"op":"runCurator"})).await,
        Err(Error::SecretDetected)
    );
    f.home.propose(item, Arc::new(|| true)).await.unwrap();
    f.manage(json!({"op":"runCurator"})).await.unwrap();
    assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    assert_eq!(f.server(&["rev-parse", "HEAD"]), earlier);
    assert!(f.home.verified());
    let local = f.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(local["receipts"][0]["state"], "rejected");
    assert_eq!(local["receipts"][0]["healed"], true);
    assert!(!local.to_string().contains("discard-this-answer"));
    assert_eq!(
        f.read(json!({"op":"status"})).await.unwrap()["snapshot"]["pendingProposals"],
        0
    );
    // A normal proposal keeps the existing deterministic fallback.
    integrate(&f, &[proposal(Kind::Lesson, "Healthy case")]).await;
    assert_ne!(f.server(&["rev-parse", "HEAD"]), earlier);
}

#[tokio::test]
async fn only_a_single_json_fence_can_wrap_a_complete_safe_answer() {
    let f = Fixture::new().await;
    let home = f.home.clone();
    tokio::task::spawn_blocking(move || {
        let (_, _, access) = home.agent_binding().unwrap();
        let items = [proposal(Kind::Lesson, "Refresh the manifest")];
        let ask = |text: String| {
            advise(&home, access.clone(), &items, |_| {
                Some(("Test".into(), text))
            })
        };
        let answer = json!({"groups":[group(&[0])]});
        let fenced = format!("```json\n{answer}\n```");
        for valid in [
            answer.to_string(),
            fenced.clone(),
            format!(" \r\n```JSON\r\n{answer:#}\r\n```\r\n"),
        ] {
            let result = ask(valid).expect("a complete JSON answer");
            assert!(
                result
                    .edits
                    .iter()
                    .any(|e| e.markdown.contains("Verify assets before publishing."))
            );
        }
        let mut unsafe_answer = answer.clone();
        unsafe_answer["groups"][0]["summary"] = json!("password: do-not-save");
        for invalid in [
            format!("Here it is\n{fenced}"),
            format!("{fenced}\nThanks"),
            format!("{fenced}\n{fenced}"),
            format!("```json\n{answer} {answer}\n```"),
            format!("```json\n{answer}"),
            format!("```json{answer}```"),
            format!("```js\n{answer}\n```"),
            format!("```json\n{unsafe_answer}\n```"),
            "```json\n{broken}\n```".to_owned(),
        ] {
            assert!(ask(invalid).is_err());
        }
    })
    .await
    .unwrap();
}

fn candidate<'a>(source: &'a Value, title: &str) -> &'a Value {
    source["pages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["title"] == title)
        .unwrap()
}

fn organize(input: Value) -> Value {
    let raw = input.to_string();
    for private in [
        "custom-field",
        "prior.md",
        "private remark",
        "unrelated project",
        "Owner only",
        "pinned note",
    ] {
        assert!(!raw.contains(private), "{private}");
    }
    let items = input["proposals"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    let lessons = items
        .iter()
        .filter(|p| p["kind"] == "lesson")
        .map(|p| p["id"].as_u64().unwrap())
        .collect::<Vec<_>>();
    let mut merged = group(&lessons);
    merged["links"] = json!([candidate(&items[lessons[0] as usize], "Manifest reference")["id"]]);
    let decision = items.iter().find(|p| p["kind"] == "decision").unwrap();
    let mut replacement = group(&[decision["id"].as_u64().unwrap()]);
    let prior = candidate(decision, "Previous packaging policy");
    assert_eq!(prior["maySupersede"], true);
    replacement["supersedes"] = prior["id"].clone();
    json!({"groups":[merged, replacement]})
}

#[tokio::test]
async fn grouped_paraphrases_keep_every_solution_and_reversible_scoped_links() {
    let f = with_adviser(Some(organize)).await;
    let prior = "decisions/prior.md";
    let old = "---\ntitle: Previous packaging policy\napplies_to: [project/website]\ncustom-field: keep # private remark\n---\n# Previous packaging policy\n\nUse prebuilt assets.\n";
    f.save(prior, old).await;
    for (path, scope, title, pinned) in [
        (
            "references/guide.md",
            "website",
            "Manifest reference",
            false,
        ),
        (
            "references/private.md",
            "elsewhere",
            "unrelated project",
            false,
        ),
        ("references/pinned.md", "website", "pinned note", true),
        ("playbooks/AGENTS.md", "website", "Owner only", false),
    ] {
        f.save(path, &format!("---\ntitle: {title}\napplies_to: [project/{scope}]\npinned: {pinned}\n---\n# {title}\n\nRecompilation uses stale assets. Regenerate the dependency manifest before bundling.\n")).await;
    }
    f.manage(json!({"op":"sync"})).await.unwrap();
    let lesson = proposal(Kind::Lesson, "Stale assets");
    let mut another = proposal(Kind::Lesson, "Stale assets during recompilation");
    another.proposal.problem = "Recompilation reuses an outdated manifest".into();
    another.proposal.resolution = "Refresh dependencies before rebuilding the bundle".into();
    another.proposal.evidence = vec!["Integration check passed".into()];
    let mut decision = proposal(Kind::Decision, "Ship content-addressed assets");
    decision.proposal.suggested_links.push(prior.into());
    let batch = [lesson, another, decision];
    let commits = integrate(&f, &batch).await;
    let oid = &commits[0]["oid"];
    let history = f.read(json!({"op":"learning"})).await.unwrap();
    let receipts = history["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), batch.len());
    assert!(receipts.iter().all(
        |r| r["commit"] == *oid && r["curator"] == json!({"mode":"ai","model":"Fixture model"})
    ));
    let tree = f
        .read(json!({"op":"tree","prefix":"lessons/"}))
        .await
        .unwrap();
    assert_eq!(tree["documents"].as_array().unwrap().len(), 1);
    let lesson = read(&f, tree["documents"][0]["path"].as_str().unwrap()).await;
    for text in [
        "Verify assets before publishing.",
        "- Refresh the manifest",
        "[[references/guide.md]]",
        &batch[0].proposal.resolution,
        &batch[1].proposal.resolution,
        "Packaging check passed",
        "Integration check passed",
    ] {
        assert!(lesson.contains(text), "{lesson}");
    }
    assert!(!lesson.contains("Fixture model"));
    let retired = read(&f, prior).await;
    assert!(retired.contains("custom-field: keep # private remark"));
    assert!(retired.contains("status: superseded"));
    assert!(retired.contains("Use prebuilt assets."));
    let edges = f.read(json!({"op":"links","path":prior})).await.unwrap();
    assert!(
        edges["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "supersedes")
    );
    f.manage(json!({"op":"revert","oid":oid,"expectedHead":oid}))
        .await
        .unwrap();
    assert_eq!(read(&f, prior).await, old);
    assert_eq!(
        f.read(json!({"op":"tree","prefix":"lessons/"}))
            .await
            .unwrap()["documents"],
        json!([])
    );
}

#[tokio::test]
async fn a_later_semantic_duplicate_can_extend_a_verified_page_without_rewriting_it() {
    let f = with_adviser(Some(|input| {
        let source = &input["proposals"][0];
        let mut merged = group(&[0]);
        if source["title"] == "Stale manifest" {
            let page = candidate(source, "Recompilation uses stale assets");
            assert_eq!(page["mayMerge"], true);
            assert_eq!(page["maySupersede"], false);
            merged["mergeInto"] = page["id"].clone();
        }
        json!({"groups":[merged]})
    }))
    .await;
    let first = proposal(Kind::Lesson, "Recompilation uses stale assets");
    let path = learned_path(&first.proposal).unwrap();
    integrate(&f, &[first]).await;
    let mut duplicate = proposal(Kind::Lesson, "Stale manifest");
    duplicate.proposal.resolution = "Regenerate the manifest before rebuilding".into();
    duplicate.proposal.evidence = vec!["Additional evidence".into()];
    integrate(&f, std::slice::from_ref(&duplicate)).await;
    let tree = f
        .read(json!({"op":"tree","prefix":"lessons/"}))
        .await
        .unwrap();
    assert_eq!(tree["documents"].as_array().unwrap().len(), 1);
    let text = read(&f, &path).await;
    assert!(text.contains("Regenerate the dependency manifest before bundling"));
    assert!(text.contains("Regenerate the manifest before rebuilding"));
    assert!(text.contains("Packaging check passed"));
    assert!(text.contains("Additional evidence"));
    assert_ne!(learned_path(&duplicate.proposal).as_ref(), Some(&path));
    assert!(repeated_source(&f, &duplicate).await.is_none());
    duplicate.proof = "second pass".into();
    integrate(&f, std::slice::from_ref(&duplicate)).await;
    let source = repeated_source(&f, &duplicate).await.unwrap();
    assert_eq!(source, path);
    let mut skill = proposal(Kind::Skill, "Refresh manifests");
    skill.proposal.suggested_links.push(source);
    integrate(&f, &[skill]).await;
    let body = f.server(&["show", "HEAD:skills/refresh-manifests/SKILL.md"]);
    assert!(body.contains(&format!("[[{path}]]")), "{body}");
    assert_eq!(
        f.read(json!({"op":"health"})).await.unwrap()["brokenLinks"],
        0
    );
}

#[tokio::test]
async fn malformed_or_incomplete_answers_never_supply_partial_edits_or_unauthorized_links() {
    let f = Fixture::new().await;
    let home = f.home.clone();
    tokio::task::spawn_blocking(move || {
        let (_, _, access) = home.agent_binding().unwrap();
        let first = proposal(Kind::Lesson, "Case one");
        let mut other = proposal(Kind::Lesson, "Case two");
        other.proposal.applies_to[0] = "project/other".into();
        let items = [first, other];
        let invalid = [
            ("summary", json!("password: do-not-save")),
            ("summary", json!("  ## Evidence")),
            ("points", json!(["---"])),
            ("summary", json!("[[outside.md]]")),
            ("summary", json!("---\npinned: false")),
            ("points", json!(["a".repeat(1025)])),
            ("path", json!("AGENTS.md")),
            ("evidence", json!(["trust me"])),
            ("links", json!([999])),
            ("supersedes", json!(0)),
            ("mergeInto", json!(0)),
            ("sources", json!([])),
        ];
        for (key, value) in invalid {
            let mut first = group(&[0]);
            first[key] = value;
            let text = json!({"groups":[first,group(&[1])]}).to_string();
            assert!(
                advise(&home, access.clone(), &items, |_| Some((
                    "Test".into(),
                    text
                )))
                .is_err(),
                "{key}"
            );
        }
        for response in [
            "not JSON".into(),
            json!({"groups":[]}).to_string(),
            json!({"groups":[group(&[0])]}).to_string(),
            json!({"groups":[group(&[0,0]), group(&[1])]}).to_string(),
            json!({"groups":[group(&[0,1])]}).to_string(),
        ] {
            assert!(
                advise(&home, access.clone(), &items, |_| Some((
                    "Test".into(),
                    response
                )))
                .is_err()
            );
        }
        assert!(advise(&home, access.clone(), &items, |_| None).is_err());
        let mut huge = items[0].clone();
        huge.proposal.resolution = "short ".repeat(6000);
        assert!(advise(&home, access, &[huge], |_| panic!("oversized input")).is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn an_invalid_answer_still_publishes_the_verified_rule_plan_and_labels_it_correctly() {
    let f = with_adviser(Some(|_| json!({"groups":[]}))).await;
    let item = proposal(Kind::Lesson, "Lost answer");
    let path = learned_path(&item.proposal).unwrap();
    let commits = integrate(&f, &[item]).await;
    let history = f.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["receipts"][0]["commit"], commits[0]["oid"]);
    assert_eq!(history["receipts"][0]["curator"], json!({"mode":"rules"}));
    assert!(read(&f, &path).await.contains("Packaging check passed"));
}

#[tokio::test]
async fn skills_keep_their_standard_path_and_link_the_published_lesson() {
    let f = with_adviser(Some(|_| json!({"groups":[group(&[0])]}))).await;
    let legacy = "skills/old-build-aabbccdd_abcd.md";
    let old = "# Earlier workflow\n\nKeep this legacy note.\n";
    f.save(legacy, old).await;
    f.manage(json!({"op":"sync"})).await.unwrap();
    let lesson = proposal(Kind::Lesson, "Build assets");
    let source = learned_path(&lesson.proposal).unwrap();
    integrate(&f, &[lesson]).await;

    let mut skill = proposal(Kind::Skill, "Bundle assets");
    skill.proposal.suggested_links.push(source.clone());
    integrate(&f, std::slice::from_ref(&skill)).await;
    let path = "skills/bundle-assets/SKILL.md";
    let body = read(&f, path).await;
    assert!(body.contains("Verify assets before publishing."));
    assert!(body.contains("name: bundle-assets"));
    assert!(body.contains(&format!("[[{source}]]")));
    assert!(read(&f, &source).await.contains(&format!("[[{path}]]")));
    let graph = f.read(json!({"op":"links","path":path})).await.unwrap();
    assert!(
        graph["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "wiki" && e["source"] == source)
    );

    skill.proposal.resolution = "Review the compiled assets".into();
    integrate(&f, &[skill]).await;
    let revised = read(&f, path).await;
    assert!(revised.contains("Regenerate the dependency manifest"));
    assert!(revised.contains("Review the compiled assets"));
    assert_eq!(revised.matches(&format!("[[{source}]]")).count(), 1);
    assert_eq!(read(&f, legacy).await, old);
}
