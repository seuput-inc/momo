use super::*;

fn reasons(hit: &Value) -> &[Value] {
    hit["reason"].as_array().unwrap()
}

#[test]
fn automatic_folder_restrictions_apply_before_body_and_metadata_limits() {
    let mut corpus = Corpus::new();
    for n in 0..128 {
        corpus.write(&format!("archive-{n:03}.md"), "# Recovery\nCheckpoints");
    }
    corpus.write("lessons/guide.md", "# Recovery guide\nCheckpoints");
    corpus.write("lessons-extra/guide.md", "# Recovery\nCheckpoints");
    corpus.write("skills/guide.md", "# Recovery\nCheckpoints");
    corpus.write(
        "lessons/other.md",
        "---\napplies_to: [project/other]\n---\n# Recovery\nCheckpoints",
    );
    corpus.reconcile();
    for query in ["Recovery", "Checkpoints"] {
        let page = corpus.read(json!({
            "op":"search", "automatic":true, "project":"editor",
            "folders":["lessons"], "query":query
        }));
        assert_eq!(page["hits"].as_array().unwrap().len(), 1, "{page}");
        assert_eq!(page["hits"][0]["path"], "lessons/guide.md");
    }
    assert_eq!(
        corpus.search("Recovery")["hits"].as_array().unwrap().len(),
        5
    );
}

#[test]
fn exact_name_and_same_project_survive_a_window_full_of_matching_titles() {
    let mut corpus = Corpus::new();
    for n in 0..120 {
        corpus.write(&format!("a{n:03}.md"), "# Queue changes\nPacing");
    }
    corpus.write("z-name.md", "# Queue");
    corpus.write(
        "z-project.md",
        "---\napplies_to: [project/editor]\n---\n# Local\nPacing",
    );
    corpus.write(
        "z-foreign.md",
        "---\napplies_to: [project/foreign]\n---\n# Pacing",
    );
    corpus.reconcile();
    assert_eq!(corpus.search("Queue")["hits"][0]["path"], "z-name.md");
    let page =
        corpus.read(json!({"op":"search","query":"Pacing","project":"editor","automatic":true}));
    assert_eq!(page["hits"][0]["path"], "z-project.md", "{page}");
    assert!(!page.to_string().contains("z-foreign.md"));
}

#[test]
fn literal_identifier_and_split_spellings_can_both_be_found_but_typos_are_manual() {
    let mut corpus = Corpus::new();
    corpus.write("exact.md", "# Allocator\nrebuild_cache");
    corpus.write("variant.md", "# Allocator\nrebuildCache");
    corpus.reconcile();
    let alternate = corpus.search("rebuild_cache");
    assert_eq!(alternate["hits"][0]["path"], "exact.md", "{alternate}");
    assert_eq!(alternate["hits"][1]["path"], "variant.md");
    let typo = corpus.search("Alloctor");
    assert!(reasons(&typo["hits"][0]).contains(&json!("spelling")));
    let automatic = corpus.read(json!({"op":"search", "query":"Alloctor","automatic":true}));
    assert_eq!(automatic["hasHits"], false);
}

#[test]
fn metadata_beats_a_common_body_even_after_the_candidate_window() {
    let mut corpus = Corpus::new();
    for i in 0..128 {
        corpus.write(
            &format!("background/{i:03}.md"),
            "# Notes\nPacketRetry cold boot JournalSync FileMonitor ledgerReset",
        );
    }
    for (name, metadata) in [
        ("title", "title: PacketRetry"),
        ("alias", "aliases: [cold boot]"),
        ("tag", "tags: [JournalSync]"),
        (
            "scope",
            "applies_to: [symbol:FileMonitor, file:src/ledgerReset.rs]",
        ),
    ] {
        corpus.write(
            &format!("z-{name}.md"),
            &format!("---\n{metadata}\n---\n# Reference\nRelevant document."),
        );
    }
    corpus.reconcile();
    for (query, field) in [
        ("PacketRetry", "title"),
        ("PacketRet", "title"),
        ("cold boot", "alias"),
        ("cold boo", "alias"),
        ("JournalSync", "tag"),
        ("journalSy", "tag"),
        ("FileMonitor", "scope"),
        ("src/ledgerReset.rs", "scope"),
    ] {
        let result = corpus.search(query);
        let first = &result["hits"][0];
        assert_eq!(first["path"], format!("z-{field}.md"), "{query} {result}");
        assert!(reasons(first).contains(&json!(field)), "{query} {first}");
    }
}

#[test]
fn verification_rewards_repeated_recent_success_over_a_single_pass() {
    let mut corpus = Corpus::new();
    for p in ["a.md", "z.md"] {
        corpus.write(p, "# Commit queue\nResolve conflicts");
    }
    corpus.reconcile();
    let once = corpus.index.current("a.md").unwrap().1;
    let often = corpus.index.current("z.md").unwrap().1;
    corpus.index.outcome("a.md", &once, true).unwrap();
    for _ in 0..10 {
        corpus.index.outcome("z.md", &often, true).unwrap();
    }
    assert_eq!(corpus.search("conflicts")["hits"][0]["path"], "z.md");
    for _ in 0..32 {
        corpus.index.outcome("z.md", &often, false).unwrap();
    }
    let hits = corpus.search("conflicts");
    assert_eq!(hits["hits"][0]["path"], "a.md");
    assert!(!reasons(&hits["hits"][1]).contains(&json!("verified")));
}

#[test]
fn authority_counts_independent_wiki_sources_and_cannot_overrule_exact_titles() {
    let mut corpus = Corpus::new();
    corpus.write("a.md", "# Secondary\nDelivery retry [[a]]");
    corpus.write("z.md", "# Primary\nDelivery retry");
    corpus.write("exact.md", "# Delivery\nGuide");
    corpus.write("spam.md", &"[[a]] ".repeat(128));
    for n in 0..12 {
        corpus.write(&format!("ref-{n}.md"), "[[z]] [More](a.md)");
    }
    corpus.reconcile();
    let hits = corpus.search("retry");
    assert_eq!(hits["hits"][0]["path"], "z.md", "{hits}");
    assert!(reasons(&hits["hits"][0]).contains(&json!("hub")));
    assert_eq!(corpus.search("Delivery")["hits"][0]["path"], "exact.md");
}

#[test]
fn strong_wiki_neighbors_fill_sparse_results_and_keep_scope_and_revision_checks() {
    let mut corpus = Corpus::new();
    let seed = "# CadenceHint\n[[detail]] [[stray]] [[elsewhere]] [[old]]";
    corpus.write("seed.md", seed);
    corpus.write("detail.md", "# Retry interval\n[[seed]] [[deeper]]");
    corpus.write("deeper.md", "# Next");
    corpus.write("stray.md", "# Weak association");
    corpus.write(
        "elsewhere.md",
        "---\napplies_to: [project/other]\n---\n# Other\n[[seed]]",
    );
    corpus.write("old.md", "---\nstatus: archived\n---\n# Archived\n[[seed]]");
    corpus.reconcile();
    let query = json!({"op":"search","project":"editor","query":"CadenceHint"});
    let result = corpus.read(query.clone());
    let hits = result["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{result}");
    assert_eq!(hits[0]["path"], "seed.md");
    assert_eq!(hits[1]["path"], "detail.md");
    assert!(reasons(&hits[1]).contains(&json!("neighbor")));
    let ticket = json!({"op":"section","ref":hits[1]["ref"]});
    assert_eq!(corpus.read(ticket.clone())["path"], "detail.md");
    corpus.write("detail.md", "# Another version");
    assert_eq!(
        corpus.index.query(&ticket, "private", 1),
        Err(Error::RevisionConflict)
    );
    assert_eq!(
        corpus.read(query.clone())["hits"].as_array().unwrap().len(),
        1
    );
    corpus.write("detail.md", "# Retry interval\n[[seed]] [[deeper]]");
    corpus.write("seed.md", "# Changed");
    assert_eq!(corpus.read(query)["hasHits"], false);
}
