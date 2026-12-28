use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering},
};

use momo_services::home_repo::curator::{
    Assistance, Candidate, CuratorPort, Election, Lease, Phase,
};

use super::super::tests::Fixture;
use super::*;

mod hybrid;

fn proposal(kind: Kind, title: &str) -> Submission {
    Submission {
        source: "local-test-only".into(),
        proof: "checked".into(),
        proposal: Proposal {
            title: title.into(),
            kind,
            problem: "Recompilation uses stale assets".into(),
            resolution: "Regenerate the dependency manifest before bundling".into(),
            evidence: vec!["Packaging check passed".into()],
            suggested_links: Vec::new(),
            applies_to: vec!["project/website".into(), "file:src/index.rs".into()],
        },
    }
}

#[test]
fn only_matching_problems_solutions_and_scopes_merge() {
    let first = proposal(Kind::Lesson, "Stale assets");
    let mut duplicate = first.clone();
    duplicate.proposal.evidence = vec!["Second check passed".into()];
    duplicate.proposal.applies_to.reverse();
    duplicate.proposal.resolution = "Regenerate the dependency manifest\nbefore bundling".into();
    let mut other = first.clone();
    other.proposal.applies_to[0] = "project/another".into();
    let mut different = first.clone();
    different.proposal.resolution = "Rebuild the bundle".into();
    let grouped = merge(&[first, duplicate, other, different]).unwrap();
    assert_eq!(grouped.len(), 3);
    assert_eq!(grouped[0].evidence.len(), 2);
    let paths = grouped
        .iter()
        .map(|p| destination(p, None).unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(paths.len(), 3);
    for path in paths {
        let suffix = path
            .strip_suffix(".md")
            .unwrap()
            .rsplit_once('-')
            .unwrap()
            .1;
        let (first, last) = suffix.split_once('_').unwrap();
        assert_eq!((first.len(), last.len()), (8, 4));
    }
}

#[test]
fn corrections_merge_additional_references_only_for_the_same_decision() {
    let mut first = proposal(Kind::Correction, "Stale assets");
    first.proposal.suggested_links = vec!["decisions/old.md".into()];
    let mut second = first.clone();
    second
        .proposal
        .suggested_links
        .push("references/checks.md".into());
    let mut different = second.clone();
    different.proposal.suggested_links[0] = "decisions/unrelated.md".into();
    let grouped = merge(&[first, second, different]).unwrap();
    assert_eq!(grouped.len(), 2);
    assert_eq!(
        grouped[0].suggested_links,
        ["decisions/old.md", "references/checks.md"]
    );
}

#[test]
fn model_strings_are_plain_text_and_cannot_choose_a_file_or_create_a_link() {
    let mut item = proposal(Kind::Skill, "../../AGENTS.md\n---\npinned: true");
    item.proposal.resolution =
        "1. Use [notes](file:///tmp/outside.md) and [[other.md]]\n- Verify the result".into();
    let docs = plan(|_| Ok(json!({"documents":[]})), &[item]).unwrap();
    let doc = docs
        .iter()
        .find(|edit| edit.path.starts_with("skills/"))
        .unwrap();
    assert_eq!(doc.path.matches('/').count(), 2);
    assert!(doc.path.ends_with("/SKILL.md"));
    assert!(!doc.path.contains(".."));
    assert!(!doc.markdown.contains("\npinned: true"));
    assert!(!doc.markdown.contains("[notes]("));
    assert!(!doc.markdown.contains("[[other.md]]"));
    assert!(doc.markdown.contains("\n1. Use "));
    assert!(doc.markdown.contains("\n2. Verify the result"));
    assert!(doc.markdown.contains("[[index.md]]"));
    assert!(!doc.markdown.contains("local-test-only"));
}

#[test]
fn corrections_cannot_retire_shared_other_project_or_pinned_decisions() {
    let mut item = proposal(Kind::Correction, "Use the new packaging approach");
    item.proposal
        .suggested_links
        .push("decisions/prior.md".into());
    for (scopes, pinned) in [
        (json!([]), false),
        (json!(["project/other"]), false),
        (json!(["project/website", "project/other"]), false),
        (json!(["project/website", "Project/other"]), false),
        (json!(["project/website"]), true),
    ] {
        let query = |request: Value| {
            assert_eq!(request["op"], "tree");
            Ok(
                json!({"documents":[{"path":"decisions/prior.md","title":"Prior","appliesTo":scopes,
                "pinned":pinned,"status":"active"}]}),
            )
        };
        assert_eq!(
            plan(query, std::slice::from_ref(&item)).unwrap_err(),
            Error::Forbidden
        );
    }
}

#[test]
fn an_owner_index_and_unrelated_commentary_survive_navigation_changes() {
    let mut text = "# Local index\n\nDo not delete.\n\n## Decisions\n- [Old](decisions/old.md)\n- Read the old decision for context.\n".to_owned();
    markdown::add_entry(&mut text, "decisions/new.md", "New");
    markdown::archive_entry(&mut text, "decisions/old.md", "Old");
    assert!(text.starts_with("# Local index\n\nDo not delete."));
    assert!(text.contains("- Read the old decision for context."));
    assert!(text.contains("## Archive\n\n- [Old](decisions/old.md)"));
    assert_eq!(text.matches("decisions/old.md").count(), 1);
    let pinned = plan(
        |_| Ok(json!({"documents":[{"path":INDEX, "pinned":true}]})),
        &[proposal(Kind::Playbook, "Bundle")],
    )
    .unwrap();
    assert_eq!(pinned.len(), 1);
    assert!(pinned[0].path.starts_with("playbooks/"));
}

#[test]
fn new_evidence_does_not_expand_a_documents_scope_or_rewrite_an_owners_solution() {
    let item = proposal(Kind::Lesson, "Build");
    let p = merge(std::slice::from_ref(&item)).unwrap().remove(0);
    let path = destination(&p, None).unwrap();
    let generated = markdown::new_document(&path, &p, None, "").unwrap();
    for (scopes, text) in [
        (json!([]), generated.clone()),
        (
            json!(p.applies_to),
            generated.replace("stale assets", "stale assets in another workflow"),
        ),
        (
            json!(p.applies_to),
            "# Owner changed the solution".to_owned(),
        ),
    ] {
        let query = |request: Value| match request["op"].as_str() {
            Some("tree") => Ok(
                json!({"documents":[{"path":path,"pinned":false,"title":"Build",
                "appliesTo":scopes,"status":"active","blob":"old"}]}),
            ),
            Some("document") => Ok(json!({"blob":"old","markdown":text})),
            _ => unreachable!(),
        };
        assert_eq!(
            plan(query, std::slice::from_ref(&item)).unwrap_err(),
            Error::Forbidden
        );
    }
}

// Isolate the election from the document planner. The actual service still
// validates, publishes, reindexes and reverts on a local bare Git transport.
struct Writer {
    home: Weak<HomeRepo>,
    term: AtomicU64,
    answer: Option<fn(Value) -> Value>,
}

impl CuratorPort for Writer {
    fn candidates(&self, _: &Election) -> Result<Vec<Candidate>> {
        Ok(vec![])
    }
    fn acquire(&self, election: &Election) -> Result<Lease> {
        let generation = self.term.fetch_add(1, Ordering::AcqRel) + 1;
        Ok(Lease {
            binding: election.binding.clone(),
            head: election.head.clone(),
            device: election.device.clone(),
            generation,
            token: format!("holder-{generation}"),
            expires_at: momo_base::clock::wall_ms() + 60_000,
            members: vec![election.device.clone()],
            votes: vec![election.device.clone()],
        })
    }
    fn current(&self, _: &Lease, _: &Election, _: Phase) -> bool {
        true
    }
    fn reserve(&self, _: &Lease, _: &Election, _: &str) -> Result<()> {
        Ok(())
    }
    fn evidence_valid(&self, submission: &Submission) -> bool {
        matches!(
            submission.proof.as_str(),
            "checked" | "second pass" | "third pass" | r#"{"proof":{"observation":{}}}"#
        )
    }
    fn verified_target(&self, binding: &str, proposal: &Proposal) -> Option<(String, String)> {
        let home = self.home.upgrade()?;
        let (current, _, access) = home.agent_binding().ok()?;
        (binding == current).then(|| verified_target(&home, access, proposal))?
    }
    fn model(&self) -> Option<String> {
        self.answer.map(|_| "Fixture model".into())
    }
    fn assist(&self, _: &Lease, proposals: &[Submission]) -> Result<Assistance> {
        let home = self.home.upgrade().ok_or(Error::CuratorBusy)?;
        let (_, _, access) = home.agent_binding()?;
        advise(&home, access, proposals, |prompt| {
            assert!(!prompt.contains("local-test-only"));
            assert!(!prompt.contains("Packaging check passed"));
            assert!(!prompt.contains("project/website"));
            let input = serde_json::from_str(prompt.lines().last()?).unwrap();
            Some((self.model()?, (self.answer?)(input).to_string()))
        })
    }
    fn prepare(&self, _: &Lease, proposals: &[Submission]) -> Result<Vec<DocumentEdit>> {
        let home = self.home.upgrade().ok_or(Error::CuratorBusy)?;
        let (_, _, access) = home.agent_binding()?;
        prepare(&home, access, proposals)
    }
    fn release(&self, _: &Lease) {}
    fn published(&self, _: &str, _: &[String], _: &str) -> Result<()> {
        Ok(())
    }
}

async fn integrate(f: &Fixture, items: &[Submission]) -> Value {
    for item in items {
        f.home
            .propose(item.clone(), Arc::new(|| true))
            .await
            .unwrap();
    }
    f.manage(json!({"op":"runCurator"})).await.unwrap();
    f.read(json!({"op":"history"})).await.unwrap()["commits"].take()
}

async fn read(f: &Fixture, path: &str) -> String {
    f.read(json!({"op":"document","path":path})).await.unwrap()["markdown"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn repeated_source(f: &Fixture, item: &Submission) -> Option<String> {
    let home = f.home.clone();
    let key = item.key().unwrap();
    let queued = learned_path(&item.proposal).unwrap();
    tokio::task::spawn_blocking(move || {
        let (id, _, access) = home.agent_binding().unwrap();
        home.repeated_source(&id, &key, &queued, &access).unwrap()
    })
    .await
    .unwrap()
}

async fn fixture() -> Fixture {
    with_adviser(None).await
}

#[tokio::test]
async fn a_promoted_procedure_links_its_playbook_even_before_the_first_publication() {
    for separate in [false, true] {
        let f = fixture().await;
        let procedure = proposal(Kind::Playbook, "Rebuild assets");
        let mut skill = proposal(Kind::Skill, "Bundle assets");
        let source = learned_path(&procedure.proposal).unwrap();
        let path = learned_path(&skill.proposal).unwrap();
        skill.proposal.suggested_links.push(source.clone());
        if separate {
            integrate(&f, &[procedure]).await;
            integrate(&f, &[skill]).await;
        } else {
            integrate(&f, &[skill, procedure]).await;
        }
        let git_page = |name: &str| f.server(&["show", &format!("HEAD:{name}")]);
        assert!(git_page(&path).contains(&format!("[[{source}]]")));
        assert!(git_page(&source).contains(&format!("[[{path}]]")));
        assert_eq!(
            f.read(json!({"op":"health"})).await.unwrap()["brokenLinks"],
            0
        );
    }
}

async fn with_adviser(answer: Option<fn(Value) -> Value>) -> Fixture {
    let f = Fixture::new().await;
    f.home
        .register_curator(Arc::new(Writer {
            home: Arc::downgrade(&f.home),
            term: 0.into(),
            answer,
        }))
        .unwrap();
    f
}

#[tokio::test]
async fn one_git_batch_updates_the_graph_keeps_history_and_is_reversible() {
    let f = fixture().await;
    let path = "decisions/빌드/배포 #1.md";
    let old = "---\napplies_to: [project/website]\ncustom: keep # local\n---\n# Previous choice\n\nOriginal text.\n";
    f.save(path, old).await;
    f.manage(json!({"op":"sync"})).await.unwrap();
    let index = read(&f, INDEX).await;
    let mut correction = proposal(Kind::Correction, "검증한 배포 정책");
    correction.proposal.suggested_links.push(path.into());
    let lesson = proposal(Kind::Lesson, "Recompile assets");
    let mut another = lesson.clone();
    another.proposal.evidence = vec!["Unit tests passed".into()];
    let batch = [
        correction,
        lesson,
        another,
        proposal(Kind::Playbook, "Bundle procedure"),
        proposal(Kind::Skill, "Bundle assets"),
        proposal(Kind::Reference, "Manifest reference"),
    ];
    let commits = integrate(&f, &batch).await;
    assert_eq!(commits.as_array().unwrap().len(), 3);
    let oid = &commits[0]["oid"];
    let all = f.read(json!({"op":"learning"})).await.unwrap();
    let receipts = all["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), batch.len());
    assert!(
        receipts
            .iter()
            .all(|r| r["commit"] == *oid && r["state"] == "published")
    );
    assert_eq!(integrate(&f, &batch).await, commits);

    let tree = f.read(json!({"op":"tree"})).await.unwrap();
    let documents = tree["documents"].as_array().unwrap();
    let catalog = read(&f, INDEX).await;
    assert!(catalog.contains("Contributing guidelines"));
    for prefix in [
        "lessons/",
        "decisions/",
        "playbooks/",
        "skills/",
        "references/",
    ] {
        let active = documents
            .iter()
            .filter(|d| d["status"] == "active" && d["path"].as_str().unwrap().starts_with(prefix))
            .collect::<Vec<_>>();
        assert_eq!(active.len(), 1, "{prefix}");
        let name = active[0]["path"].as_str().unwrap();
        let text = read(&f, name).await;
        assert!(catalog.contains(active[0]["title"].as_str().unwrap()));
        assert!(text.contains("Packaging check passed"));
        assert!(!text.contains("local-test-only"));
        assert!(text.contains("[[index.md]]"));
        if prefix == "lessons/" {
            assert!(text.contains("Unit tests passed"));
        }
        if matches!(prefix, "skills/" | "playbooks/") {
            assert!(text.contains("**Procedure**"));
        }
    }
    let prior = read(&f, path).await;
    assert!(prior.contains("Original text."));
    assert!(prior.contains("custom: keep # local"));
    assert!(prior.contains("status: superseded"));
    let graph = f.read(json!({"op":"links","path":path})).await.unwrap();
    let successor = graph["links"]
        .as_array()
        .unwrap()
        .iter()
        .find(|edge| edge["kind"] == "superseded_by")
        .unwrap()["target"]
        .as_str()
        .unwrap();
    for kind in ["wiki", "supersedes"] {
        assert!(
            graph["backlinks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|edge| edge["kind"] == kind && edge["source"] == successor)
        );
    }
    let active = f
        .read(json!({"op":"search","query":"Previous choice","project":"website","automatic":true}))
        .await
        .unwrap();
    assert!(
        !active["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["path"] == path)
    );
    f.manage(json!({"op":"revert","oid":oid,"expectedHead":oid}))
        .await
        .unwrap();
    assert_eq!(read(&f, path).await, old);
    assert_eq!(read(&f, INDEX).await, index);
    assert_eq!(integrate(&f, &batch).await.as_array().unwrap().len(), 4);
}

#[tokio::test]
async fn later_evidence_merges_into_the_existing_lesson_once() {
    let f = fixture().await;
    let mut lesson = proposal(Kind::Lesson, "Bundle corrections");
    integrate(&f, std::slice::from_ref(&lesson)).await;
    lesson.proposal.title = "Regenerate bundle manifests".into();
    lesson.proposal.kind = Kind::Correction;
    lesson
        .proposal
        .evidence
        .push("Second verification passed".into());
    let commits = integrate(&f, std::slice::from_ref(&lesson)).await;
    assert_eq!(commits.as_array().unwrap().len(), 3);
    let tree = f
        .read(json!({"op":"tree","prefix":"lessons/"}))
        .await
        .unwrap();
    assert_eq!(tree["documents"].as_array().unwrap().len(), 1);
    let index = read(&f, INDEX).await;
    assert_eq!(index.matches("(lessons/").count(), 1);
    assert!(index.contains("Bundle corrections"));
    let text = read(&f, tree["documents"][0]["path"].as_str().unwrap()).await;
    for proof in &lesson.proposal.evidence {
        assert_eq!(text.matches(proof).count(), 1);
    }
}

fn observation() -> Submission {
    use momo_services::home_repo::curator::OBSERVATION_EVIDENCE;

    let mut first = proposal(Kind::Reference, "Stale assets");
    first.proof = r#"{"proof":{"observation":{}}}"#.into();
    first.proposal.evidence = vec![OBSERVATION_EVIDENCE.into()];
    first.proposal.applies_to.truncate(1);
    first
}

#[test]
fn similar_observations_share_a_page_in_one_batch() {
    let first = observation();
    let mut second = first.clone();
    second.proposal.resolution.push_str(" locally");
    let edits = plan(|_| Ok(json!({})), &[first.clone(), second.clone()]).unwrap();
    assert_eq!(edits.len(), 2);
    let page = edits.iter().find(|doc| doc.path != INDEX).unwrap();
    assert!(markdown::same_solution(page, &first.proposal));
    assert!(markdown::same_solution(page, &second.proposal));
}

#[tokio::test]
async fn similar_observations_share_a_page_and_index_entry_across_batches() {
    let f = fixture().await;
    let first = observation();
    let mut second = first.clone();
    second.proposal.resolution.push_str(" locally");
    let mut third = first.clone();
    third.proposal.problem.push('.');
    third.proposal.resolution.push_str(" again");
    integrate(&f, std::slice::from_ref(&first)).await;
    integrate(&f, &[second.clone(), third.clone()]).await;
    assert_eq!(read(&f, INDEX).await.matches("(references/").count(), 1);
    let path = learned_path(&first.proposal).unwrap();
    let text = read(&f, &path).await;
    assert!(text.contains("confidence: low"));
    assert_eq!(text.matches(&first.proposal.evidence[0]).count(), 1);
    for item in [&first, &second, &third] {
        assert!(contains_solution(&text, &item.proposal));
    }

    let mut elsewhere = third.clone();
    elsewhere.proposal.applies_to = vec!["project/another".into()];
    let mut unrelated = first.clone();
    unrelated.proposal.resolution = "Disable caching for generated images".into();
    let mut verified = first.clone();
    verified.proof = "checked".into();
    verified.proposal.evidence = vec!["Packaging check passed".into()];
    integrate(&f, &[elsewhere, unrelated, verified]).await;
    assert_eq!(read(&f, INDEX).await.matches("(references/").count(), 4);
    assert_eq!(read(&f, &path).await, text);
}

#[test]
fn similar_observations_leave_protected_or_rewritten_pages_alone() {
    let prior = observation().proposal;
    let path = learned_path(&prior).unwrap();
    let mut next = observation();
    next.proposal.problem.push('.');
    let body = markdown::new_document(&path, &prior, None, "").unwrap();
    for (field, value, markdown) in [
        ("pinned", json!(true), body.clone()),
        ("confidence", json!("high"), body.clone()),
        ("status", json!("superseded"), body.clone()),
        ("appliesTo", json!(["project/another"]), body.clone()),
        (
            "title",
            json!("Rewritten"),
            body.replace("stale assets", "other assets"),
        ),
    ] {
        let mut node = json!({"path":path,"title":prior.title,"appliesTo":prior.applies_to,
            "status":"active","confidence":"low","pinned":false,"blob":"old"});
        node[field] = value;
        let edits = plan(
            |request| {
                Ok(match request["op"].as_str() {
                    Some("learning") => json!({"receipts":[{
                        "state":"published","proposal":prior,"evidenceKind":"observation"
                    }]}),
                    Some("tree") => json!({"documents":[node]}),
                    Some("document") => json!({"markdown":markdown,"blob":"old"}),
                    _ => unreachable!(),
                })
            },
            std::slice::from_ref(&next),
        )
        .unwrap();
        assert!(edits.iter().all(|doc| doc.path != path), "{field}");
    }
}

#[tokio::test]
async fn a_repeat_strengthens_the_exact_active_solution_without_a_git_write() {
    let f = fixture().await;
    let mut lesson = proposal(Kind::Lesson, "Recompilation uses stale assets");
    let path = learned_path(&lesson.proposal).unwrap();
    let before = integrate(&f, std::slice::from_ref(&lesson)).await;
    let request =
        json!({"op":"search","query":"stale assets","project":"website","automatic":true});
    let verified = async || {
        f.read(request.clone()).await.unwrap()["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| {
                hit["path"] == path
                    && hit["reason"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r == "verified")
            })
    };
    assert!(!verified().await);
    lesson.proof = "second pass".into();
    for _ in 0..2 {
        assert_eq!(integrate(&f, std::slice::from_ref(&lesson)).await, before);
    }
    assert!(verified().await);
    assert_eq!(repeated_source(&f, &lesson).await.as_ref(), Some(&path));
    let receipts = f.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(receipts["receipts"][0]["verifiedCount"], 2);
    assert_eq!(receipts["receipts"].as_array().unwrap().len(), 1);
    let doc = f.read(json!({"op":"document","path":path})).await.unwrap();
    f.home.request(
        Channel::Save,
        json!({"opId":"owner-rewrite", "expectedBlob":doc["blob"], "path":path,
            "markdown":doc["markdown"].as_str().unwrap().replace(&lesson.proposal.resolution, "Use a different method.")}),
        Arc::new(|| true),
        None,
    ).await.unwrap();
    f.manage(json!({"op":"sync"})).await.unwrap();
    let saved = f.server(&["rev-parse", "HEAD"]);
    lesson.proof = "third pass".into();
    integrate(&f, std::slice::from_ref(&lesson)).await;
    assert!(repeated_source(&f, &lesson).await.is_none());
    assert_eq!(f.server(&["rev-parse", "HEAD"]), saved);
    assert!(
        !verified().await,
        "the new owner revision did not pass this check"
    );
}

#[tokio::test]
async fn a_reconfirmed_decision_accumulates_evidence_without_superseding_itself() {
    let f = fixture().await;
    let mut item = proposal(Kind::Decision, "Ensure assets are current");
    integrate(&f, std::slice::from_ref(&item)).await;
    let request = json!({"op":"tree","prefix":"decisions/"});
    let original = f.read(request.clone()).await.unwrap();
    let path = original["documents"][0]["path"].as_str().unwrap();
    item.proposal.kind = Kind::Correction;
    item.proposal.suggested_links.push(path.into());
    item.proposal.evidence = vec!["Desktop checks passed".into()];
    integrate(&f, std::slice::from_ref(&item)).await;
    let tree = f.read(request.clone()).await.unwrap();
    assert_eq!(tree["documents"].as_array().unwrap().len(), 1);
    let current = read(&f, path).await;
    assert!(current.contains("Packaging check passed"));
    assert!(current.contains("Desktop checks passed"));
    assert!(!current.contains("superseded"));
    assert!(!current.contains(&format!("[[{path}]]")));
    item.proposal.resolution = "Always use a fresh content hash".into();
    integrate(&f, &[item]).await;
    let tree = f.read(request).await.unwrap();
    assert_eq!(tree["documents"].as_array().unwrap().len(), 2);
    assert!(read(&f, path).await.contains("status: superseded"));
}

#[test]
fn promotion_creates_reciprocal_links_even_when_skill_arrives_first() {
    let lesson = proposal(Kind::Lesson, "Build assets");
    let source = learned_path(&lesson.proposal).unwrap();
    let mut skill = proposal(Kind::Skill, "Bundle assets");
    skill.proposal.suggested_links.push(source.clone());
    let mut alternate = skill.clone();
    alternate.proposal.resolution = "Reinstall dependencies".into();
    let docs = plan(|_| Ok(json!({"documents":[]})), &[skill, lesson, alternate]).unwrap();
    let path = "skills/bundle-assets/SKILL.md";
    let body = &docs.iter().find(|doc| doc.path == path).unwrap().markdown;
    assert!(body.contains("name: bundle-assets"));
    assert!(
        body.lines().any(|line| line.starts_with("description: ")
            && line.contains("Recompilation uses stale assets")),
        "{body}"
    );
    assert!(body.contains("Reinstall dependencies"));
    assert_eq!(body.matches(&format!("[[{source}]]")).count(), 1);
    let original = &docs.iter().find(|doc| doc.path == source).unwrap().markdown;
    assert_eq!(original.matches(&format!("[[{path}]]")).count(), 1);
}

#[test]
fn synced_patches_extend_a_matching_procedure_without_replacing_owner_notes() {
    let mut skill = proposal(Kind::Skill, "bundle-assets");
    skill.proposal.applies_to.clear();
    skill.proposal.resolution = "Build the `bundle`".into();
    let docs = plan(
        |_| Ok(json!({"documents":[]})),
        std::slice::from_ref(&skill),
    )
    .unwrap();
    let mut doc = docs
        .into_iter()
        .find(|doc| doc.path.starts_with("skills/"))
        .unwrap();
    doc.markdown = doc
        .markdown
        .replacen("---\n", "---\ncustom: keep # local\n", 1);
    doc.markdown.push_str("\nOwner notes.\n");
    let query = |request: Value| match request["op"].as_str().unwrap() {
        "tree" if request["prefix"] == doc.path => Ok(
            json!({"documents":[{"path":doc.path, "appliesTo":[], "blob":"prior", "pinned":false, "title":"bundle-assets","status":"active"}]}),
        ),
        "tree" => Ok(json!({"documents":[]})),
        "document" => Ok(json!({"blob":"prior","markdown":doc.markdown})),
        _ => panic!("unexpected query"),
    };
    skill
        .proposal
        .resolution
        .push_str("\n\n## Troubleshooting\n\nCheck the cache");
    let updated = plan(query, std::slice::from_ref(&skill)).unwrap();
    let after = updated.iter().find(|edit| edit.path == doc.path).unwrap();
    assert_eq!(after.expected_blob.as_deref(), Some("prior"));
    assert!(after.markdown.contains("custom: keep # local"));
    assert!(after.markdown.contains("Owner notes."));
    assert!(after.markdown.contains(&skill.proposal.resolution));
    assert_eq!(after.markdown.matches("Build the `bundle`").count(), 1);
    skill.proposal.resolution = "Unrelated procedure".into();
    assert_eq!(plan(query, &[skill]).unwrap_err(), Error::Forbidden);
}

#[test]
fn reserved_device_titles_get_stable_portable_skill_names() {
    for title in ["con", "PRN", "aux", "nul", "com0", "COM9", "lpt0", "LPT9"] {
        let name = skill_name(title);
        assert!(name.starts_with(&format!("{}-", title.to_ascii_lowercase())));
        assert_eq!(skill_name(&name), name);
    }
    assert_eq!(skill_name("com10"), "com10");
}
