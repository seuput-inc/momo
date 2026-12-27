use std::fs;

use super::*;

#[test]
fn tree_uses_literal_prefixes_and_keeps_page_boundaries() {
    assert_eq!(prefix_end(""), None);
    assert_eq!(prefix_end("\u{10ffff}"), None);
    assert_eq!(prefix_end("a\u{10ffff}").as_deref(), Some("b"));
    assert_eq!(prefix_end("\u{d7ff}").as_deref(), Some("\u{e000}"));

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir(&root).unwrap();
    for name in [
        "a.md",
        "b.md",
        "가%_[1].md",
        "가%_[2].md",
        "가xy[3].md",
        "나.md",
    ] {
        fs::write(root.join(name), "# Page").unwrap();
    }
    let mut index = Index::open(&dir.path().join("index.sqlite")).unwrap();
    index.reconcile(&root, None).unwrap();
    let page = |offset| {
        index
            .tree(&json!({"prefix":"가%_[","limit":1,"offset":offset}))
            .unwrap()
    };
    let first = page(0);
    assert_eq!(first["documents"][0]["path"], "가%_[1].md");
    assert_eq!(first["truncated"], true);
    let second = page(1);
    assert_eq!(second["documents"][0]["path"], "가%_[2].md");
    assert_eq!(second["truncated"], false);
    assert_eq!(page(2)["documents"], json!([]));
}

#[test]
fn local_edges_keep_only_selected_nodes_and_explicit_missing_targets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("docs");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("z.md"),
        "---\nconfidence: high\npinned: true\ntags: [ui]\napplies_to: [project/ui]\n---\n# \"Root\"\n[[b]] [[missing]] [[a]]",
    )
    .unwrap();
    fs::write(root.join("a.md"), "# A\n[[b]]").unwrap();
    fs::write(root.join("b.md"), "# B").unwrap();
    let mut index = Index::open(&dir.path().join("index.sqlite")).unwrap();
    index.reconcile(&root, None).unwrap();
    let graph = index
        .graph(&json!({"path":"z.md","hops":2,"limit":2}))
        .unwrap();
    assert_eq!(graph["truncated"], true);
    let first = &graph["nodes"][0];
    assert_eq!(first["path"], "z.md");
    assert_eq!(first["confidence"], "high");
    assert_eq!(first["pinned"], true);
    assert_eq!(first["tags"], json!(["ui"]));
    assert_eq!(first["appliesTo"], json!(["project/ui"]));
    assert!(!first.as_object().unwrap().contains_key("indexError"));
    assert_eq!(graph["nodes"][1]["path"], "a.md");
    let edges = graph["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 2);
    assert_eq!(edges[0].get("target"), Some(&Value::Null));
    assert_eq!(edges[0]["rawTarget"], "missing");
    assert!(edges[0].get("targetHeading").is_none());
    assert!(edges[0]["excerpt"].is_string());
    assert_eq!(edges[1]["target"], "a.md");
    assert!(
        index.graph(&json!({})).unwrap()["edges"][0]
            .get("excerpt")
            .is_none()
    );
    for invalid in [json!("../z.md"), json!(".gitignore"), json!(false)] {
        for hops in [1, 2] {
            assert_eq!(
                index.graph(&json!({"path":invalid,"hops":hops})),
                Err(Error::InvalidPath)
            );
        }
    }
    fs::write(root.join("z.md"), "changed").unwrap();
    for hops in [1, 2] {
        assert_eq!(
            index.graph(&json!({"path":"z.md","hops":hops})),
            Err(Error::RevisionConflict)
        );
    }
    fs::remove_file(root.join("z.md")).unwrap();
    assert_eq!(
        index.graph(&json!({"path":"z.md","hops":2})),
        Err(Error::InvalidPath)
    );
}

#[test]
fn center_checks_follow_the_current_root_and_never_reuse_an_earlier_result() {
    let dir = tempfile::tempdir().unwrap();
    let mut index = Index::open(&dir.path().join("index.sqlite")).unwrap();
    let request = json!({"path":"guide.md", "hops":2});
    for title in ["First", "Second"] {
        let root = dir.path().join(title);
        fs::create_dir(&root).unwrap();
        let guide = root.join("guide.md");
        let text = format!("# {title}");
        fs::write(&guide, &text).unwrap();
        index.reconcile(&root, None).unwrap();
        assert_eq!(index.graph(&request).unwrap()["nodes"][0]["title"], title);
        fs::write(&guide, "# Changed").unwrap();
        assert_eq!(index.graph(&request), Err(Error::RevisionConflict));
        #[cfg(unix)]
        {
            // Even identical bytes are no authority to follow a link.
            let other = root.join("other.md");
            fs::write(&other, &text).unwrap();
            fs::remove_file(&guide).unwrap();
            std::os::unix::fs::symlink(other, &guide).unwrap();
            assert!(index.graph(&request).is_err());
        }
    }
}

#[test]
fn edge_page_counts_escaped_bytes_without_discarding_rows_that_fit() {
    let db = Connection::open_in_memory().unwrap();
    let mut stmt = db
        .prepare(
            "WITH RECURSIVE series(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM series WHERE i < 100)
         SELECT 's', NULL, ?1, 'wiki', NULL, NULL, NULL FROM series",
        )
        .unwrap();
    let raw = "\"한\n".repeat(40_000);
    let one = json!({"source":"s","target":null,"rawTarget":raw,"kind":"wiki"});
    let bytes = serde_json::to_vec(&one).unwrap().len() + 1;
    let budget = (momo_remote::remote::codec::MAX_FRAME_BYTES - 1024) / 2;
    let (items, truncated) = page(stmt.query([raw]).unwrap(), edge, None, 100).unwrap();
    assert!(truncated);
    assert_eq!(items.as_array().unwrap().len(), budget / bytes);
    assert_eq!(items[0], one);
}
