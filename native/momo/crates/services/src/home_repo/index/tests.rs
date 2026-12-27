use super::*;

mod incremental;
mod quality;
mod ranking;

#[test]
fn protection_fails_closed_on_incomplete_or_ambiguous_frontmatter() {
    let pinned = |text: &str| match check_replacement(Some(text), text) {
        Ok(()) => Ok(false),
        Err(Error::Forbidden) => Ok(true),
        Err(error) => Err(error),
    };
    assert_eq!(pinned("# pinned: true"), Ok(false));
    assert_eq!(pinned("---\npinned: true\n---\nText"), Ok(true));
    assert_eq!(pinned("---\n'pinned': true\n---\nText"), Ok(true));
    assert_eq!(pinned("---\r\npinned: false\r\n---\r\nText"), Ok(false));
    assert!(pinned("---\npinned: true").is_err());
    assert!(pinned("---\npinned: true\npinned: false\n---\n").is_err());
    assert!(pinned("---\npinned: [true]\n---\n").is_err());
    assert!(pinned("---\npinned: unknown\n---\n").is_err());
    assert!(pinned("---\ntags: [broken\n---\nText").is_err());
}

struct Corpus {
    root: PathBuf,
    db: PathBuf,
    index: Index,
    // Drop the SQLite handle before removing its directory on Windows.
    _temp: tempfile::TempDir,
}

impl Corpus {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repository");
        fs::create_dir(&root).unwrap();
        let db = temp.path().join("profile/index.sqlite");
        let index = Index::open(&db).unwrap();
        Self {
            _temp: temp,
            root,
            db,
            index,
        }
    }

    fn write(&self, path: &str, body: &str) {
        let file = self.root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, body).unwrap();
    }

    fn reconcile(&mut self) -> u64 {
        self.index.reconcile(&self.root, Some("main")).unwrap()
    }

    fn update(&mut self, paths: &[&str]) -> u64 {
        let paths = paths.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        self.index.update(&self.root, Some("main"), &paths).unwrap()
    }

    fn read(&self, request: Value) -> Value {
        self.index.query(&request, "private", 1).unwrap()
    }

    fn search(&self, query: &str) -> Value {
        self.read(json!({"op":"search","query":query,"limit":5}))
    }
}

#[test]
fn verification_follows_the_exact_blob_until_the_document_changes() {
    let mut corpus = Corpus::new();
    let path = "lessons/parcel.md";
    let verified = |c: &Corpus| {
        c.search("Parcel")["hits"][0]["reason"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "verified")
    };
    corpus.write(path, "# Parcel\nRefresh the parser.");
    corpus.reconcile();
    let blob = corpus.index.current(path).unwrap().1;
    assert!(!verified(&corpus));
    corpus.index.outcome(path, &blob, true).unwrap();
    assert!(verified(&corpus));
    corpus.update(&[path]);
    assert!(verified(&corpus));
    corpus.index.outcome(path, &blob, false).unwrap();
    let usage = |c: &Corpus| {
        c.index
            .db
            .query_row(
                "SELECT verified_successes, verified_failures FROM usage",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()
            .unwrap()
    };
    assert_eq!(usage(&corpus), Some((1, 1)));
    corpus.write(path, "# Parcel\nReplace the parser.");
    corpus.update(&[path]);
    assert!(!verified(&corpus));
    assert_eq!(
        corpus.index.outcome(path, &blob, true),
        Err(Error::RevisionConflict)
    );
    assert_eq!(usage(&corpus), None);
    assert!(!verified(&corpus));
}

#[test]
fn plain_markdown_rebuilds_without_touching_the_clone_or_the_inbox() {
    let mut corpus = Corpus::new();
    let body = "---\r\ntitle: 한국어 문서\r\ntags: [git, api]\r\npinned: true\r\ncustom: 'unchanged'\r\n---\r\n# 문서\r\n## **연결** 방법\r\n인증토큰을 생성하세요.\r\n### Code\r\ncreateOmpApi HTTPServer FooBar foo_bar gh-auth CAFÉ 日本語 支付服务\r\n";
    let path = "projects/SyncFlow.md";
    corpus.write(path, body);
    corpus.write(".gitignore", "*.sqlite\n");
    corpus.write("index.md", "# Start\n[Standard](projects/SyncFlow.md)");
    let inbox = corpus.db.with_file_name("inbox.sqlite");
    fs::write(&inbox, "untouched").unwrap();
    assert_eq!(corpus.reconcile(), 1);
    assert_eq!(corpus.reconcile(), 1);
    assert_eq!(corpus.index.generation().unwrap(), 1);
    let node = corpus.read(json!({"op":"tree","prefix":"projects/"}))["documents"][0].clone();
    assert_eq!(node["title"], "한국어 문서");
    assert_eq!(node["pinned"], true);
    assert_eq!(node["tags"], json!(["api", "git"]));
    let outline = corpus.read(json!({"op":"outline","path":path}));
    let headings = outline["outline"].as_array().unwrap();
    assert_eq!(headings.len(), 3);
    assert_eq!(headings[1]["heading"], "연결 방법");
    assert_eq!(headings[2]["level"], 3);
    let start = headings[1]["startByte"].as_u64().unwrap() as usize;
    let end = headings[1]["endByte"].as_u64().unwrap() as usize;
    let section = "## **연결** 방법\r\n인증토큰을 생성하세요.\r\n";
    assert_eq!(&body[start..end], section);
    assert_eq!(
        corpus.read(json!({"op":"section","path":path,"heading":"연결-방법"}))["text"],
        section
    );
    assert_eq!(
        corpus.read(json!({"op":"document","path":path}))["markdown"],
        body
    );
    for query in [
        "토큰",
        "인증",
        "연결에서",
        "한국어",
        "한",
        "Omp",
        "Server",
        "Foo",
        "Bar",
        "createOmpApi",
        "gh-auth",
        "auth",
        "foo_bar",
        "cafe",
        "日本",
        "服务",
        "Flow",
        "git",
    ] {
        let hits = corpus.search(query);
        assert_eq!(hits["hits"][0]["path"], path, "{query}: {hits}");
    }
    assert_eq!(corpus.search("없는단어")["hasHits"], false);
    for query in ["", "\"': )((*", "NOT a:b", "   ", "*OR"] {
        let _ = corpus.search(query);
    }
    assert_eq!(corpus.index.rebuild(&corpus.root, Some("main")).unwrap(), 2);
    assert_eq!(corpus.search("Omp")["hits"].as_array().unwrap().len(), 1);
    drop(corpus.index);
    fs::write(&corpus.db, "damaged index").unwrap();
    corpus.index = Index::open(&corpus.db).unwrap();
    assert_eq!(corpus.reconcile(), 1);
    assert_eq!(corpus.search("토큰")["hits"][0]["path"], path);
    assert_eq!(fs::read_to_string(&inbox).unwrap(), "untouched");
    assert_eq!(fs::read_to_string(corpus.root.join(path)).unwrap(), body);
    assert_eq!(
        firewall::files(&corpus.root).unwrap(),
        [".gitignore", "index.md", path]
    );
}

#[test]
fn linked_documents_are_resolved_again_on_add_rename_ambiguity_and_delete() {
    let mut corpus = Corpus::new();
    let source = "projects/one.md";
    let target = "lessons/First guide.md";
    corpus.write(
        source,
        concat!(
            "# One\n[[이름#항목|표시]] and [[별칭]]\n",
            "[Read](../lessons/First%20guide.md#%ED%95%AD%EB%AA%A9)\n",
            "[outside](https://example.invalid/page.md)\n[escape](../../escape.md)\n",
            "[[missing]]\n",
        ),
    );
    corpus.reconcile();
    let links = || json!({"op":"links","path":source});
    assert!(
        corpus.read(links())["links"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["target"].is_null())
    );
    let page = "---\naliases: [별칭]\n---\n# 이름\n## 항목\nText";
    corpus.write(target, page);
    corpus.update(&[target]);
    let result = corpus.read(links());
    let outgoing = result["links"].as_array().unwrap();
    assert_eq!(outgoing.len(), 4, "{result}");
    assert_eq!(outgoing[0]["kind"], "wiki");
    assert_eq!(outgoing[0]["target"], target);
    assert_eq!(outgoing[0]["targetHeading"], "항목");
    assert_eq!(outgoing[1]["target"], target);
    assert_eq!(outgoing[2]["kind"], "markdown");
    assert_eq!(outgoing[2]["target"], target);
    assert_eq!(outgoing[2]["targetHeading"], "항목");
    assert_eq!(outgoing[3]["target"], Value::Null);
    assert_eq!(
        corpus.read(json!({"op":"links","path":target}))["backlinks"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    corpus.write("second.md", page);
    corpus.update(&["second.md"]);
    let ambiguous = corpus.read(links());
    assert_eq!(ambiguous["links"][0]["target"], Value::Null);
    assert_eq!(ambiguous["links"][1]["target"], Value::Null);
    assert_eq!(ambiguous["links"][2]["target"], target);
    fs::remove_file(corpus.root.join("second.md")).unwrap();
    fs::rename(corpus.root.join(target), corpus.root.join("moved.md")).unwrap();
    corpus.update(&[target, "second.md", "moved.md", "moved.md"]);
    let renamed = corpus.read(links());
    assert_eq!(renamed["links"][0]["target"], "moved.md");
    assert_eq!(renamed["links"][2]["target"], Value::Null);
    fs::remove_file(corpus.root.join("moved.md")).unwrap();
    corpus.reconcile();
    let deleted = corpus.read(links());
    assert_eq!(deleted["links"][0]["target"], Value::Null);
    assert_eq!(deleted["links"][0]["rawTarget"], "이름#항목");
}

#[test]
fn graph_handles_cycles_isolates_supersession_filters_and_limits() {
    let mut corpus = Corpus::new();
    corpus.write(
        "a.md",
        "---\ntags: [git]\napplies_to: [project/ui]\nsupersedes: [b.md]\n---\n# Alpha",
    );
    corpus.write(
        "b.md",
        "---\nstatus: superseded\nsuperseded_by: a.md\n---\n# Beta\n[[c]]",
    );
    corpus.write("c.md", "# Gamma\n[[b]]\n[[broken]]");
    corpus.write("d.md", "# Orphan");
    corpus.reconcile();
    let global = corpus.read(json!({"op":"graph"}));
    assert_eq!(global["nodes"].as_array().unwrap().len(), 4);
    assert_eq!(global["edges"].as_array().unwrap().len(), 5, "{global}");
    assert_eq!(global["edges"][0]["kind"], "supersedes");
    assert_eq!(global["edges"][0]["target"], "b.md");
    let local = corpus.read(json!({"op":"graph","path":"a.md","hops":1}));
    assert_eq!(local["nodes"].as_array().unwrap().len(), 2);
    assert_eq!(local["edges"].as_array().unwrap().len(), 2);
    let two = corpus.read(json!({"op":"graph","path":"a.md","hops":2}));
    assert_eq!(two["nodes"].as_array().unwrap().len(), 3);
    assert_eq!(two["edges"].as_array().unwrap().len(), 5);
    for filter in [
        json!({"op":"graph","tag":"git"}),
        json!({"op":"graph","project":"ui"}),
    ] {
        let graph = corpus.read(filter);
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(graph["nodes"][0]["path"], "a.md");
    }
    assert_eq!(
        corpus.read(json!({"op":"graph","status":"superseded"}))["nodes"][0]["path"],
        "b.md"
    );
    assert_eq!(
        corpus.read(json!({"op":"graph","limit":2}))["truncated"],
        true
    );
    let second = corpus.read(json!({"op":"tree","offset":1,"limit":1}));
    assert_eq!(second["documents"][0]["path"], "b.md");
    assert_eq!(second["truncated"], true);
}

#[test]
fn references_expire_and_revalidate_authorization_blob_and_working_tree() {
    let mut corpus = Corpus::new();
    let body = "# Topic\nIntro\n## Code\ncreateOmpApi\n## Other\nTail\n";
    corpus.write("page.md", body);
    corpus.reconcile();
    let hit = corpus.search("Omp")["hits"][0].clone();
    assert_eq!(hit["heading"], "Code");
    assert_eq!(hit["revision"], firewall::blob(body.as_bytes()));
    let req = json!({"op":"section","ref":hit["ref"]});
    assert_eq!(corpus.read(req.clone())["text"], "## Code\ncreateOmpApi\n");
    assert_eq!(corpus.index.query(&req, "other", 1), Err(Error::Forbidden));
    assert_eq!(
        corpus.index.query(&req, "private", 2),
        Err(Error::Forbidden)
    );
    corpus
        .index
        .references
        .borrow_mut()
        .front_mut()
        .unwrap()
        .expires = std::time::Instant::now();
    assert_eq!(
        corpus.index.query(&req, "private", 1),
        Err(Error::Forbidden)
    );
    let req = json!({"op":"section","ref":corpus.search("Omp")["hits"][0]["ref"]});
    corpus.write("page.md", "# Edited\nOnly new words");
    assert_eq!(corpus.search("Omp")["hasHits"], false);
    assert_eq!(
        corpus.index.query(&req, "private", 1),
        Err(Error::RevisionConflict)
    );
    corpus.update(&["page.md"]);
    assert_eq!(
        corpus.index.query(&req, "private", 1),
        Err(Error::RevisionConflict)
    );
    assert_eq!(corpus.search("Omp")["hasHits"], false);
    assert_eq!(corpus.search("Edited")["hasHits"], true);
    for bad in ["../private.md", ".gitignore", ".git/config", "/private.md"] {
        assert_eq!(
            corpus
                .index
                .query(&json!({"op":"document","path":bad}), "private", 1),
            Err(Error::InvalidPath)
        );
    }
}

#[test]
fn search_applies_scope_before_ranking_and_excludes_retired_or_low_trust_in_automatic_mode() {
    let mut corpus = Corpus::new();
    for (name, meta) in [
        ("unscoped", "confidence: high"),
        ("same", "applies_to: [project/editor]\nconfidence: high"),
        ("other", "applies_to: [project/other]"),
        ("old", "status: superseded"),
        ("archived", "status: archived"),
        ("draft", "status: draft"),
        ("low", "confidence: low"),
    ] {
        corpus.write(
            &format!("{name}.md"),
            &format!("---\n{meta}\n---\n# Title\nCommonTerm\n"),
        );
    }
    corpus.write("seed.md", "[[same]]");
    corpus.reconcile();
    let hits = corpus.read(json!({"op":"search","query":"CommonTerm","project":"editor","automatic":true,"near":"seed.md"}));
    let docs = hits["hits"].as_array().unwrap();
    assert_eq!(docs.len(), 2, "{hits}");
    assert_eq!(docs[0]["path"], "same.md");
    let reasons = docs[0]["reason"].as_array().unwrap();
    assert!(reasons.contains(&json!("project")) && reasons.contains(&json!("neighbor")));
    assert_eq!(docs[1]["path"], "unscoped.md");
    let hits = corpus.read(json!({"op":"search","query":"CommonTerm","automatic":true}));
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    assert_eq!(
        corpus.search("CommonTerm")["hits"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        corpus.index.query(
            &json!({"op":"search","query":"a".repeat(2050)}),
            "private",
            1
        ),
        Err(Error::TooLarge)
    );
}

#[test]
fn incomplete_frontmatter_retains_last_good_projection_but_never_applies_old_offsets() {
    let mut corpus = Corpus::new();
    corpus.write("page.md", "---\ntitle: Original\n---\n# Body\nPriorWord");
    corpus.reconcile();
    let incomplete = "---\ntitle: Draft\npinned: ";
    corpus.write("page.md", incomplete);
    corpus.update(&["page.md"]);
    let doc = corpus.read(json!({"op":"document","path":"page.md"}));
    assert_eq!(doc["markdown"], incomplete);
    assert_eq!(doc["indexError"], "frontmatter");
    let tree = corpus.read(json!({"op":"tree"}));
    assert_eq!(tree["documents"][0]["title"], "Original");
    assert_eq!(tree["documents"][0]["indexError"], "frontmatter");
    assert_eq!(corpus.search("PriorWord")["hasHits"], false);
    assert_eq!(
        corpus
            .index
            .query(&json!({"op":"outline","path":"page.md"}), "private", 1),
        Err(Error::RevisionConflict)
    );
    corpus.write("page.md", "---\ntitle: Fixed\n---\n# Retry\nCurrentWord");
    corpus.reconcile();
    assert_eq!(corpus.search("CurrentWord")["hits"][0]["title"], "Fixed");
    assert_eq!(corpus.search("PriorWord")["hasHits"], false);
    assert!(
        corpus.read(json!({"op":"tree"}))["documents"][0]
            .get("indexError")
            .is_none()
    );
}

#[test]
fn unsafe_or_out_of_space_refresh_rolls_back_the_whole_batch_and_converges() {
    let mut corpus = Corpus::new();
    corpus.write("a.md", "# Original\n");
    corpus.write("z.md", "Last");
    corpus.reconcile();
    corpus.write("a.md", "# New\n");
    corpus.write("z.md", "password: dummyFixture\n");
    assert_eq!(
        corpus.index.reconcile(&corpus.root, None),
        Err(firewall::Reason::Secret.at("z.md"))
    );
    assert_eq!(corpus.index.generation().unwrap(), 1);
    assert_eq!(
        corpus.index.query(&json!({"op":"tree"}), "private", 1),
        Err(Error::IndexRebuilding)
    );
    let count: i64 = corpus
        .index
        .db
        .query_row(
            "SELECT count(*) FROM document_fts WHERE document_fts MATCH 'Original'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    corpus.write("z.md", &"test ".repeat(40_000));
    corpus
        .index
        .db
        .execute_batch("PRAGMA max_page_count=1")
        .unwrap();
    assert_eq!(
        corpus.index.reconcile(&corpus.root, None),
        Err(Error::DiskFull)
    );
    assert_eq!(corpus.index.generation().unwrap(), 1);
    corpus
        .index
        .db
        .execute_batch("PRAGMA max_page_count=100000")
        .unwrap();
    assert_eq!(corpus.update(&["a.md"]), 2);
    assert_eq!(corpus.search("test")["hits"][0]["path"], "z.md");
    assert_eq!(corpus.search("New")["hits"][0]["path"], "a.md");
}

#[test]
fn headings_and_links_inside_markdown_code_and_comments_are_literal() {
    let mut corpus = Corpus::new();
    corpus.write(
        "literal.md",
        concat!(
            "First heading\n=============\n\n",
            "\x60[[inline]]\x60 and \x60[x](ignored.md)\x60\n\n",
            "\x60\x60\x60markdown\n# Example\n[[fence]]\n[x](ignored.md)\n\x60\x60\x60\n",
            "\n<!-- [[comment]] -->\n\n\\[[escaped]]\n",
            "[[real]] and [standard][ref]\n\n[ref]: real.md\n"
        ),
    );
    corpus.write("real.md", "# Real");
    corpus.reconcile();
    let outline = corpus.read(json!({"op":"outline","path":"literal.md"}));
    assert_eq!(outline["outline"].as_array().unwrap().len(), 1);
    assert_eq!(outline["outline"][0]["heading"], "First heading");
    let links = corpus.read(json!({"op":"links","path":"literal.md"}));
    let outgoing = links["links"].as_array().unwrap();
    assert_eq!(outgoing.len(), 2, "{links}");
    assert!(outgoing.iter().all(|edge| edge["target"] == "real.md"));
}

#[test]
#[ignore = "manual disk-backed search and graph timing, 10,000 Markdown documents"]
fn benchmark_ten_thousand_documents_and_thirty_thousand_links() {
    use std::time::{Duration, Instant};
    fn p95(mut samples: Vec<Duration>) -> Duration {
        samples.sort_unstable();
        samples[(samples.len() * 95).div_ceil(100) - 1]
    }
    fn document(n: usize) -> String {
        format!(
            "# Note{n:05}\ncreateOmpApi HTTPServer 인증토큰을 foo_bar gh-auth\n## Detail\nRecordKey{n:05} [[Note{:05}]] [[Note{:05}]] [[Note{:05}]]\n",
            (n + 1) % 10_000,
            (n + 7) % 10_000,
            (n + 101) % 10_000
        )
    }
    let mut corpus = Corpus::new();
    for n in 0..10_000 {
        corpus.write(&format!("Note{n:05}.md"), &document(n));
    }
    let start = Instant::now();
    corpus.reconcile();
    let initial = start.elapsed();
    let counts: (i64, i64) = corpus
        .index
        .db
        .query_row(
            "SELECT (SELECT count(*) FROM documents), (SELECT count(target_document) FROM edges)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (10_000, 30_000));
    {
        let graph = corpus.read(json!({"op":"graph","limit":10000}));
        assert_eq!(graph["truncated"], false);
        assert_eq!(graph["nodes"].as_array().unwrap().len(), 10_000);
        assert_eq!(graph["edges"].as_array().unwrap().len(), 30_000);
    }
    let mut search = vec![];
    let mut common = vec![];
    let mut links = vec![];
    let mut graph = vec![];
    let mut update = vec![];
    for trial in 0..45 {
        let n = trial * 197;
        let path = format!("Note{n:05}.md");
        let at = Instant::now();
        let hits = corpus.search(&format!("RecordKey{n:05}"));
        let query_time = at.elapsed();
        let hit = hits["hits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["path"] == path);
        assert!(hit, "{path}: {hits}");
        let at = Instant::now();
        let many = corpus.search(["토큰", "Omp", "gh-auth", "Server", "foo_bar"][trial % 5]);
        let broad_time = at.elapsed();
        assert_eq!(many["hits"].as_array().unwrap().len(), 5);
        let at = Instant::now();
        let backlinks = corpus.read(json!({"op":"links","path":path}));
        let links_time = at.elapsed();
        assert_eq!(backlinks["backlinks"].as_array().unwrap().len(), 3);
        let at = Instant::now();
        let local = corpus.read(json!({"op":"graph","path":path,"hops":2}));
        let graph_time = at.elapsed();
        assert_eq!(local["truncated"], false);
        assert_eq!(local["nodes"].as_array().unwrap().len(), 25);
        assert_eq!(local["edges"].as_array().unwrap().len(), 36);
        corpus.write(&path, &(document(n) + "\nExternal edit\n"));
        let at = Instant::now();
        corpus.update(&[&path]);
        let incremental = at.elapsed();
        if trial >= 5 {
            search.push(query_time);
            common.push(broad_time);
            links.push(links_time);
            graph.push(graph_time);
            update.push(incremental);
        }
    }
    eprintln!(
        "10k Markdown documents, 30k links. Full index {initial:?}. Warm p95 (40 samples) selective {:?}, common {:?}, backlinks {:?}, 2-hop graph {:?}, single edit {:?}",
        p95(search),
        p95(common),
        p95(links),
        p95(graph),
        p95(update)
    );
}

#[test]
fn derived_metadata_is_checked_after_markdown_and_url_decoding() {
    let mut corpus = Corpus::new();
    for content in [
        "# pass&#119;ord: fixtureOnly\n",
        "[Heading](page.md#pass%77ord%3AfixtureOnly)",
    ] {
        corpus.write("page.md", content);
        assert_eq!(
            corpus.index.reconcile(&corpus.root, None),
            Err(firewall::Reason::Secret.at("page.md"))
        );
        assert_eq!(corpus.index.generation().unwrap(), 0);
    }
}

#[test]
fn recall_at_five_for_mixed_language_and_identifier_queries() {
    let mut corpus = Corpus::new();
    let examples = [
        (
            "alpha.md",
            "# 인증 절차\n인증토큰을 준비합니다.",
            ["토큰", "인증에서", "절차"],
        ),
        (
            "beta.md",
            "# API entry\ncreateOmpApi adapter",
            ["Omp", "createOmpApi", "adapter"],
        ),
        (
            "gamma.md",
            "# Server\nHTTPServer receives requests",
            ["HTTP", "Server", "receives"],
        ),
        (
            "delta.md",
            "# Overrides\nfoo_bar and gh-auth",
            ["bar", "auth", "foo_bar"],
        ),
        (
            "epsilon.md",
            "# Graph\nXMLParser TreeNodeBuilder",
            ["Parser", "Node", "Builder"],
        ),
        (
            "zeta.md",
            "## International\nCAFÉ 日本語の処理 支付服务",
            ["cafe", "日本語", "服务"],
        ),
        (
            "UserProfile.md",
            "---\ntags: [desktop]\naliases: [사용자]\n---\nWelcome",
            ["Profile", "desktop", "사용자"],
        ),
        (
            "sync.md",
            "---\n\n---\n# 동기화\n연결이 끊어지면 재시도합니다.",
            ["동기화", "재시도", "연결"],
        ),
    ];
    for (name, text, _) in examples {
        corpus.write(name, text);
    }
    corpus.reconcile();
    let mut total = 0;
    let mut matched = 0;
    let mut reciprocal = 0.0;
    for (name, _, queries) in examples {
        for query in queries {
            total += 1;
            let result = corpus.search(query);
            if let Some(rank) = result["hits"]
                .as_array()
                .unwrap()
                .iter()
                .position(|hit| hit["path"] == name)
            {
                matched += 1;
                reciprocal += 1.0 / (rank + 1) as f64;
            }
        }
    }
    eprintln!(
        "Mixed-language Recall@5 {matched}/{total}, MRR@5 {:.4}",
        reciprocal / total as f64
    );
    assert_eq!((matched, total), (24, 24));
    assert_eq!(reciprocal, total as f64);
}

impl Corpus {
    fn proposed(&self, edits: &[(&str, &str)]) -> Result<()> {
        let edits = edits
            .iter()
            .map(|(path, text)| super::super::inbox::Edit {
                path: (*path).into(),
                text: Some((*text).into()),
                resolved: None,
            })
            .collect::<Vec<_>>();
        self.index.validate_edits(&self.root, &edits)
    }
}

#[test]
fn curator_preflight_checks_batch_aliases_relative_links_and_headings_without_mutating_the_index() {
    let mut corpus = Corpus::new();
    corpus.write("index.md", "# Start\n[[Old#Kept]]\n[[Owner draft]]");
    corpus.write("existing.md", "# Old\n## Kept\n");
    corpus.reconcile();
    let before = corpus.read(json!({"op":"graph"}));
    assert_eq!(corpus.proposed(&[
        ("new.md","# Added\n## First step!\n[old](existing.md#kept)\n[[New alias]]\n[site](https://example.invalid)"),
        ("lessons/guide.md","---\naliases: [New alias]\n---\n# Guide\n[go](../new.md#first-step)\n[[Added#First step!]]"),
        ("index.md","# Start\n[[Old#Kept]]\n[[Owner draft]]\n[[Guide]]"),
    ]), Ok(()));
    for (path, text) in [
        ("index.md", "# Start\n[[Owner draft]]\n[[New broken]]"),
        ("existing.md", "# Old\n## Heading renamed"),
        ("existing.md", "# New\n## Kept"),
        ("new.md", "# Old"),
        ("new.md", "# New\n[missing](missing.md)"),
        ("new.md", "# New\n[missing](existing.md#absent)"),
        ("new.md", "# New\n[[Old#absent]]"),
        ("new.md", "# New\n[escape](../../private.md)"),
        ("new.md", "# New\n[[../private]]"),
        ("new.md", "# New\n[local](file:///tmp/path.md)"),
    ] {
        assert_eq!(
            corpus.proposed(&[(path, text)]),
            Err(Error::Forbidden),
            "{path} {text}"
        );
    }
    assert_eq!(corpus.index.generation().unwrap(), 1);
    assert_eq!(corpus.read(json!({"op":"graph"})), before);
    assert!(!corpus.root.join("new.md").exists());
    assert_eq!(corpus.search("Added")["hasHits"], false);
    corpus.write("existing.md", "# External edit");
    assert_eq!(
        corpus.proposed(&[("new.md", "[[Old]]")]),
        Err(Error::RevisionConflict)
    );
}

#[test]
fn curator_preflight_checks_bidirectional_supersession_and_blocks_cycles_or_pinned_replacements() {
    let mut corpus = Corpus::new();
    corpus.write("old.md", "# Old");
    corpus.write("pinned.md", "---\npinned: true\n---\n# Rule");
    corpus.reconcile();
    let older = "---\nstatus: superseded\nsuperseded_by: new.md\n---\n# Old";
    let newer = "---\nsupersedes: [old.md]\n---\n# New";
    assert_eq!(
        corpus.proposed(&[("old.md", older), ("new.md", newer)]),
        Ok(())
    );
    for (path, text) in [
        ("old.md", older),
        ("new.md", newer),
        ("new.md", "---\nsupersedes: [missing.md]\n---\n# New"),
        (
            "new.md",
            "---\nsupersedes: [https://example.invalid]\n---\n# New",
        ),
        ("new.md", "---\nsupersedes: [pinned.md]\n---\n# New"),
        (
            "new.md",
            "---\nstatus: superseded\nsupersedes: [new.md]\nsuperseded_by: new.md\n---\n# New",
        ),
        (
            "pinned.md",
            "---\nstatus: superseded\nsuperseded_by: new.md\n---\n# Rule",
        ),
    ] {
        assert_eq!(
            corpus.proposed(&[(path, text)]),
            Err(Error::Forbidden),
            "{path} {text}"
        );
    }
    let a = "---\nstatus: superseded\nsupersedes: [b.md]\nsuperseded_by: b.md\n---\n# A";
    let b = "---\nstatus: superseded\nsupersedes: [a.md]\nsuperseded_by: a.md\n---\n# B";
    assert_eq!(
        corpus.proposed(&[("a.md", a), ("b.md", b)]),
        Err(Error::Forbidden)
    );
}

#[test]
fn ordinary_horizontal_rules_and_decomposed_hangul_preserve_source_bytes() {
    let mut corpus = Corpus::new();
    let body = "---\n# Before\n[Outside](https://example.invalid)\n\u{1110}\u{1169}\u{110F}\u{1173}\u{11AB}\n";
    corpus.write("note.md", body);
    corpus.reconcile();
    let result = corpus.search("토큰");
    assert_eq!(result["hits"][0]["heading"], "Before");
    assert_eq!(
        corpus.read(json!({"op":"document","path":"note.md"}))["markdown"],
        body
    );
}

#[test]
fn automatic_edits_preserve_unknown_frontmatter_keys_and_values() {
    let prior = "---\ntitle: First\nextra: { tool: [one, two] }\n---\n# Original";
    let valid = prior
        .replace("First", "Second")
        .replace("Original", "Edited");
    assert_eq!(check_replacement(Some(prior), &valid), Ok(()));
    for invalid in [
        "# Edited".to_owned(),
        valid.replace("two", "three"),
        valid.replace("extra:", "other:"),
    ] {
        assert_eq!(
            check_replacement(Some(prior), &invalid),
            Err(Error::Forbidden)
        );
    }
}

#[test]
fn portable_skills_use_their_name_in_the_tree_and_keep_flat_notes_readable() {
    let mut corpus = Corpus::new();
    let path = "skills/parser-check/SKILL.md";
    let legacy = "skills/parser-check-abcd.md";
    let body = "---\nname: parser-check\ndescription: Check parser output\nstatus: active\napplies_to: [project/example]\nupdated: 2026-01-01\n---\nVerify the result.";
    corpus.write(path, body);
    corpus.write(legacy, "# Legacy");
    corpus.reconcile();
    let tree = corpus.read(json!({"op":"tree","prefix":"skills/parser-check/"}));
    let node = &tree["documents"][0];
    assert_eq!(node["title"], "parser-check");
    assert_eq!(node["status"], "active");
    assert_eq!(node["appliesTo"], json!(["project/example"]));
    assert!(node["indexError"].is_null());
    for (file, expected) in [(legacy, "# Legacy"), (path, body)] {
        assert_eq!(
            corpus.read(json!({"op":"document","path":file}))["markdown"],
            expected
        );
    }
}
