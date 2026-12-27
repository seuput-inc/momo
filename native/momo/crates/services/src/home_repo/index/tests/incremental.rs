use super::*;

#[test]
fn read_statements_reject_writes_and_incomplete_projections_are_rebuilt() {
    let mut corpus = Corpus::new();
    corpus.write("portable.md", "# Portable");
    corpus.reconcile();
    assert!(matches!(
        select(&corpus.index.db, "DELETE FROM documents RETURNING path"),
        Err(Error::Forbidden)
    ));
    for damage in [
        "DROP TABLE usage",
        "DROP TABLE code_drift",
        "DELETE FROM index_state",
    ] {
        corpus.index.db.execute_batch(damage).unwrap();
        drop(corpus.index);
        corpus.index = Index::open(&corpus.db).unwrap();
        assert_eq!(corpus.index.generation().unwrap(), 0);
        corpus.reconcile();
        assert!(corpus.index.record_code_drift("portable.md", true).unwrap());
        assert_eq!(corpus.search("Portable")["hits"][0]["path"], "portable.md");
    }
}

#[test]
fn code_drift_survives_reopening_the_index_until_the_document_is_removed() {
    let mut corpus = Corpus::new();
    let path = "runtime.md";
    corpus.write(path, "# Runtime");
    let generation = corpus.reconcile();
    assert!(corpus.index.record_code_drift(path, true).unwrap());
    drop(corpus.index);
    corpus.index = Index::open(&corpus.db).unwrap();
    assert_eq!(corpus.index.generation().unwrap(), generation);
    assert_eq!(corpus.reconcile(), generation);
    assert!(!corpus.index.record_code_drift(path, true).unwrap());
    fs::remove_file(corpus.root.join(path)).unwrap();
    corpus.update(&[path]);
    assert_eq!(
        corpus
            .index
            .db
            .query_row("SELECT count(*) FROM code_drift", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn an_edit_does_not_rewrite_inbound_links_or_unchanged_sections() {
    let mut corpus = Corpus::new();
    let hub = "hub.md";
    let body = "---\naliases: [Handbook]\n---\n# Guide\nStable text\n## Details\nOriginal";
    corpus.write(hub, body);
    for n in 0..96 {
        corpus.write(&format!("inbound/{n}.md"), "[[Guide]] [[Handbook]] [[hub]]");
    }
    corpus.write("other.md", "[[Handbook]]");
    corpus.reconcile();
    // Even when the edited page itself points at the hub, its new edge
    // must not cause a write to every existing link with the same lookup.
    corpus
        .index
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER untouched_inbound BEFORE UPDATE OF target_document ON edges
         WHEN (SELECT path FROM documents WHERE id=old.source_document) LIKE 'inbound/%'
         BEGIN SELECT RAISE(ABORT,'rewrote an unrelated edge'); END;
         CREATE TEMP TRIGGER untouched_heading BEFORE DELETE ON sections
         WHEN old.heading='Guide'
         BEGIN SELECT RAISE(ABORT,'rewrote an unchanged section'); END;",
        )
        .unwrap();
    corpus.write(hub, &body.replace("Original", "Changed"));
    corpus.write("other.md", "Updated [[Handbook]]");
    assert_eq!(corpus.update(&[hub, "other.md", hub]), 2);
    assert_eq!(corpus.update(&[hub, "other.md"]), 2);
    assert_eq!(corpus.search("Changed")["hits"][0]["heading"], "Details");
    assert_eq!(corpus.search("Original")["hasHits"], false);
    let links = corpus.read(json!({"op":"links","path":hub}));
    assert_eq!(links["backlinks"].as_array().unwrap().len(), 289);
}

#[test]
fn section_reuse_tracks_shifted_offsets_and_indirect_reference_edits() {
    let mut corpus = Corpus::new();
    let page = "guide.md";
    let first = "---\naliases: [oldAlias]\n---\n# Welcome\nIntro\n## Commands\nRead [here][id]\n## Footnote\n[id]: a.md\n";
    corpus.write(page, first);
    corpus.write("a.md", "# One");
    corpus.write("b.md", "# Two");
    corpus.reconcile();
    let changed = first
        .replace("oldAlias", "expandedNickname")
        .replace("Intro", "한국어 소개")
        .replace("a.md", "b.md");
    corpus.write(page, &changed);
    corpus.update(&[page]);
    assert!(!corpus.search("oldAlias")["hasHits"].as_bool().unwrap());
    assert_eq!(corpus.search("expandedNickname")["hits"][0]["path"], page);
    assert_eq!(
        corpus.read(json!({"op":"section","path":page,"heading":"Commands"}))["text"],
        "## Commands\nRead [here][id]\n"
    );
    assert_eq!(
        corpus.read(json!({"op":"links","path":page}))["links"][0]["target"],
        "b.md"
    );
    corpus.write(page, "# Short");
    corpus.update(&[page]);
    assert_eq!(corpus.search("Commands")["hasHits"], false);
    assert_eq!(
        corpus.read(json!({"op":"links","path":page}))["links"],
        json!([])
    );
}

#[cfg(unix)]
#[test]
fn cache_upgrade_recreates_only_private_index_files_and_refuses_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let mut corpus = Corpus::new();
    corpus.write("portable.md", "# Portable");
    corpus.reconcile();
    let inbox = corpus.db.with_file_name("inbox.sqlite");
    fs::write(&inbox, b"private receipt").unwrap();
    corpus
        .index
        .db
        .execute_batch("PRAGMA user_version=1")
        .unwrap();
    drop(corpus.index);
    corpus.index = Index::open(&corpus.db).unwrap();
    assert_eq!(corpus.index.generation().unwrap(), 0);
    corpus.reconcile();
    assert_eq!(corpus.search("Portable")["hits"][0]["path"], "portable.md");
    for suffix in ["", "-wal", "-shm"] {
        let path = corpus.db.with_file_name(format!("index.sqlite{suffix}"));
        if path.exists() {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    drop(corpus.index);
    for suffix in ["-wal", "-shm", "-journal", ""] {
        let path = corpus.db.with_file_name(format!("index.sqlite{suffix}"));
        if suffix.is_empty() {
            fs::remove_file(&path).unwrap();
        }
        symlink(&inbox, &path).unwrap();
        assert!(matches!(Index::open(&corpus.db), Err(Error::InvalidPath)));
        fs::remove_file(path).unwrap();
        assert_eq!(fs::read(&inbox).unwrap(), b"private receipt");
    }
}
