use super::super::{initialize, update};
use super::*;
use rusqlite::Connection;

const NOW: u64 = 1_798_761_600_000; // 2027-01-01 UTC

fn index(pages: &[(&str, &str)]) -> Index {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
    initialize(&mut db).unwrap();
    {
        let mut batch = update::Batch::new(&db, false).unwrap();
        for &(path, body) in pages {
            batch.document(path, Some(body), None, false).unwrap();
        }
    }
    update::resolve(&db, false).unwrap();
    Index {
        db,
        root: Some("no-checkout".into()),
        references: Default::default(),
        graph_checks: Default::default(),
    }
}

#[test]
fn reads_only_the_index_and_returns_safe_counts_and_paths() {
    let index = index(&[
        ("AGENTS.md", "# Owner"),
        ("README.md", "# Readme"),
        ("index.md", "# Start\n[[linked]]"),
        ("linked.md", "# Linked\n## Existing title"),
        ("archive/retired.md", "# Old"),
        ("draft.md", "---\nstatus: draft\n---\n# Draft"),
        ("damaged.md", "---\npinned: true\n# Missing delimiter"),
        ("single.md", "# Only a self link\n[[single]]"),
        (
            "missing.md",
            "# Unresolved\n[[No match]] [[No match]] [markdown](not-a-page.md)\n[[linked#existing-title]] [[linked#missing-title]]",
        ),
        ("Users/private.md", "# Personal\n[[missing target]]"),
        ("note@private.md", "# Hidden"),
        ("../private.md", "# Escaping path"),
    ]);
    index.db.execute_batch("PRAGMA query_only=ON").unwrap();
    let health = index.health(NOW, 2, 3).unwrap();
    assert_eq!(health["orphans"], 3);
    assert_eq!(health["samples"]["orphans"], json!(["…", "…", "single.md"]));
    assert_eq!(health["brokenLinks"], 4);
    assert_eq!(health["samples"]["brokenLinks"], json!(["missing.md", "…"]));
    assert_eq!(health["quarantined"], 2);
    assert_eq!(health["pending"], 3);
    assert_eq!(health["staleDocs"], 0);
    assert_eq!(health["duplicateCandidates"], 0);
    assert!(health["score"].as_u64().unwrap() < 100);
    assert!(!health.to_string().contains("private"));
    assert!(!health.to_string().contains("No match"));
}

#[test]
fn stale_is_version_bound_and_never_retires_on_age_alone() {
    let index = index(&[
        ("old.md", "---\nupdated: 2025-01-01\n---\n# Aged"),
        ("verified.md", "---\nupdated: 2024-01-01\n---\n# Rechecked"),
        ("fresh.md", "---\nupdated: 2026-12-01\n---\n# Recent"),
        ("failed.md", "# Regression"),
        ("code.md", "# Runtime"),
    ]);
    index
        .db
        .execute_batch(
            "INSERT INTO usage(document_id,verified_successes,last_verified)
           SELECT id,1,'2026-12-20' FROM documents WHERE path='verified.md';
         INSERT INTO usage(document_id,verified_failures,last_use)
           SELECT id,1,'2026-12-21' FROM documents WHERE path='failed.md';",
        )
        .unwrap();
    index.record_code_drift("code.md", true).unwrap();
    let changes = index.db.total_changes();
    index.record_code_drift("code.md", true).unwrap();
    assert_eq!(changes, index.db.total_changes());
    let health = index.health(NOW, 0, 0).unwrap();
    assert_eq!(health["staleDocs"], 3);
    assert_eq!(
        health["samples"]["staleDocs"],
        json!(["code.md", "failed.md", "old.md"])
    );
    assert!(index.repairs(NOW, true).unwrap().is_empty());
    index.record_code_drift("code.md", false).unwrap();
    assert_eq!(index.health(NOW, 0, 0).unwrap()["staleDocs"], 2);
    index.record_code_drift("code.md", true).unwrap();
    let mut batch = update::Batch::new(&index.db, false).unwrap();
    assert!(
        !batch
            .document("code.md", Some("# Runtime"), None, false)
            .unwrap()
    );
    assert_eq!(index.health(NOW, 0, 0).unwrap()["staleDocs"], 3);
    assert!(
        batch
            .document("code.md", Some("# New content"), None, false)
            .unwrap()
    );
    assert_eq!(index.health(NOW, 0, 0).unwrap()["staleDocs"], 2);
    assert_eq!(
        index
            .db
            .query_row("SELECT count(*) FROM code_drift", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn identical_body_ignores_yaml_but_protects_scopes_pins_and_owner_files() {
    let index = index(&[
        (
            "lessons/a.md",
            "---\ncustom: left\napplies_to: [project/p]\n---\n# Guide\nKeep copies safe.",
        ),
        (
            "lessons/b.md",
            "---\ncustom: right\napplies_to: [project/p]\n---\n# Guide\nKeep copies safe.",
        ),
        (
            "lessons/c.md",
            "---\npinned: true\napplies_to: [project/p]\n---\n# Guide\nKeep copies safe.",
        ),
        (
            "lessons/d.md",
            "---\napplies_to: [project/q]\n---\n# Guide\nKeep copies safe.",
        ),
        ("lessons/AGENTS.md", "# Owner\nRetain this file."),
        ("lessons/owner.md", "# Owner\nRetain this file."),
        ("projects/one.md", "# Scoped\nOne project."),
        ("lessons/one.md", "# Scoped\nOne project."),
    ]);
    let report = index.health(NOW, 0, 0).unwrap();
    assert_eq!(report["duplicateCandidates"], 8);
    assert_eq!(
        report["samples"]["duplicateCandidates"]
            .as_array()
            .unwrap()
            .len(),
        SAMPLES
    );
    assert_eq!(
        index.repairs(NOW, true).unwrap(),
        [Repair {
            source: "lessons/b.md".into(),
            target: "lessons/a.md".into(),
            kind: RepairKind::Duplicate
        }]
    );
}

#[test]
fn similar_requires_model_and_content_overlap() {
    let index = index(&[
        (
            "alpha.md",
            "# Build guide\nRefresh the dependency cache before packaging the renderer.",
        ),
        (
            "beta.md",
            "# Build Guide\nRefresh the renderer dependency cache before packaging.",
        ),
        (
            "gamma.md",
            "# Build Guide\nResolve code conflicts by reading both revisions.",
        ),
    ]);
    assert_eq!(index.health(NOW, 0, 0).unwrap()["duplicateCandidates"], 1);
    assert!(index.repairs(NOW, false).unwrap().is_empty());
    assert_eq!(
        index.repairs(NOW, true).unwrap(),
        [Repair {
            source: "beta.md".into(),
            target: "alpha.md".into(),
            kind: RepairKind::Similar
        }]
    );
}

#[test]
fn repeated_headings_placeholders_and_distinct_owner_titles_are_diagnostic_only() {
    let corpus = index(&[
        ("one.md", "# Release planning\n"),
        ("two.md", "# Release planning\n"),
        ("a.md", "---\ntitle: Staging\n---\nTODO"),
        ("b.md", "---\ntitle: Production\n---\nTODO"),
        (
            "red.md",
            "---\ntitle: Primary\n---\nReview the deployment schedule before maintenance.",
        ),
        (
            "blue.md",
            "---\ntitle: Secondary\n---\nReview the deployment schedule before maintenance.",
        ),
    ]);
    assert_eq!(corpus.health(NOW, 0, 0).unwrap()["duplicateCandidates"], 3);
    assert!(corpus.repairs(NOW, true).unwrap().is_empty());
}

#[test]
fn matching_slugs_compare_keywords_but_a_long_shared_prefix_is_insufficient() {
    let prefix = "Check the deployment log before turning the feature flag on. ".repeat(40);
    let corpus = index(&[
        (
            "build-tools.md",
            "# Bundles\nRecord the compiler release hash after updating dependencies and rebuilding packages.",
        ),
        (
            "build_tools.md",
            "# Bundling\nRecord the compiler release hash after rebuilding packages and updating dependencies.",
        ),
        (
            "first.md",
            &format!("# Shared guidance\n{prefix} Enable the feature."),
        ),
        (
            "second.md",
            &format!("# Shared guidance\n{prefix} Never enable the feature."),
        ),
    ]);
    let report = corpus.health(NOW, 0, 0).unwrap();
    assert_eq!(report["duplicateCandidates"], 1);
    assert_eq!(
        report["samples"]["duplicateCandidates"],
        json!([["build-tools.md", "build_tools.md"]])
    );
    assert_eq!(corpus.repairs(NOW, true).unwrap().len(), 1);
}

#[test]
fn replacement_requires_an_unambiguous_active_successor() {
    let index = index(&[
        ("old.md", "# Earlier policy"),
        ("new.md", "---\nsupersedes: old.md\n---\n# Current policy"),
        ("a.md", "---\nsuperseded_by: b.md\n---\n# First"),
        ("b.md", "---\nsuperseded_by: a.md\n---\n# Second"),
        (
            "ambiguous.md",
            "---\nsuperseded_by: [one.md, two.md]\n---\n# Ambiguous",
        ),
        ("one.md", "# One"),
        ("two.md", "# Two"),
        (
            "initial.md",
            "---\nsuperseded_by: intermediate.md\n---\n# First version",
        ),
        (
            "intermediate.md",
            "---\nsuperseded_by: final.md\n---\n# Middle version",
        ),
        ("final.md", "# Latest version"),
        (
            "pinned.md",
            "---\npinned: true\nsuperseded_by: one.md\n---\n# Pinned",
        ),
    ]);
    assert_eq!(
        index.repairs(NOW, false).unwrap(),
        [Repair {
            source: "old.md".into(),
            target: "new.md".into(),
            kind: RepairKind::Superseded
        }]
    );
}

#[test]
fn a_pass_never_returns_more_than_the_small_batch_and_reuses_no_path() {
    let mut index = index(&[]);
    let mut writer = update::Batch::new(&index.db, false).unwrap();
    for n in 0..REFACTOR_LIMIT + 3 {
        let text = format!("# Document {n}\nDistinct duplicate content for {n}.");
        for suffix in ["a", "b"] {
            let path = format!("lessons/group-{n}-{suffix}.md");
            writer.document(&path, Some(&text), None, false).unwrap();
        }
    }
    update::resolve(&index.db, false).unwrap();
    let batch = index.repairs(NOW, false).unwrap();
    assert_eq!(batch.len(), REFACTOR_LIMIT);
    let paths = batch
        .iter()
        .flat_map(|repair| [&repair.source, &repair.target])
        .collect::<HashSet<_>>();
    assert_eq!(paths.len(), 2 * REFACTOR_LIMIT);
    assert_eq!(index.repairs(NOW, false).unwrap(), batch);
    index.root = None;
    assert_eq!(index.health(NOW, 0, 0), Err(Error::IndexRebuilding));
    assert_eq!(index.repairs(NOW, false), Err(Error::IndexRebuilding));
}

#[test]
fn a_korean_title_can_end_in_a_particle_but_tags_html_and_math_are_not_prose() {
    let index = index(&[
        ("target.md", "# 충돌 해결 순서"),
        (
            "examples.md",
            "예시 <code>충돌 해결 순서</code>, $충돌 해결 순서$.\n\n#충돌 해결 순서",
        ),
        ("source.md", "병합 용어는 충돌 해결 순서를 참고한다."),
    ]);
    assert_eq!(
        index.repairs(NOW, false).unwrap(),
        [Repair {
            source: "source.md".into(),
            target: "target.md".into(),
            kind: RepairKind::Link,
        }]
    );
}

#[test]
fn only_explicit_unique_prose_mentions_produce_a_new_link() {
    let index = index(&[
        ("a.md", "# Database recovery guide"),
        (
            "b.md",
            "# References\n`Database recovery guide`\n\n```\nDatabase recovery guide\n```\n",
        ),
        (
            "c.md",
            "# Labeled\n[Database recovery guide](https://example.invalid)",
        ),
        ("d.md", "# Already linked\n[[a]] Database recovery guide."),
        ("e.md", "# Scoped\nRead ambiguous title."),
        ("f.md", "# Ambiguous title"),
        ("g.md", "# Ambiguous title\nA second match."),
        (
            "source.md",
            "# Restore\nRead the Database recovery guide before starting.",
        ),
    ]);
    assert_eq!(
        index.repairs(NOW, false).unwrap(),
        [Repair {
            source: "source.md".into(),
            target: "a.md".into(),
            kind: RepairKind::Link
        }]
    );
}

#[test]
fn empty_and_large_repositories_have_bounded_samples_and_disjoint_batches() {
    let index = index(&[]);
    assert_eq!(index.health(NOW, 0, 0).unwrap()["score"], 100);
    index
        .db
        .execute_batch(
            "WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<5000)
         INSERT INTO documents(id,path,title,blob_oid,status,pinned)
           SELECT n,printf('f%04d.md',n),'Identical title','blob','active',0 FROM seq;
         INSERT INTO sections(document_id,ordinal,heading_path,level,start_byte,end_byte,body)
           SELECT id,0,'[]',0,0,12,'Shared text for all pages' FROM documents;",
        )
        .unwrap();
    let report = index.health(NOW, 0, 0).unwrap();
    assert_eq!(report["duplicateCandidates"], 5000 * 4999 / 2);
    assert_eq!(report["orphans"], 5000);
    assert_eq!(
        report["samples"]["orphans"].as_array().unwrap().len(),
        SAMPLES
    );
    let actions = index.repairs(NOW, true).unwrap();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].target, "f0001.md");
}
