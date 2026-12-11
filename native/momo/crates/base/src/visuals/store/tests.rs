use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[tokio::test]
async fn enospc_at_v21_prunes_only_after_the_latest_history_lands() {
    let _catalog = CATALOG_TESTS.lock().await;
    let mut nonce = [0; 8];
    crate::sys::random(&mut nonce).unwrap();
    let dir = std::env::temp_dir().join(format!("omp-visual-retry-{}", crate::hex(&nonce)));
    let history = dir.join("history.json");
    let full = Arc::new(AtomicBool::new(false));
    let gate = Arc::clone(&full);
    let saves = Saves::manual(Box::new(move |file, bytes, mode, dir_mode| {
        if gate.load(Ordering::SeqCst) {
            return Err(Fault::new("io", "ENOSPC: history"));
        }
        write_atomic_if(file, bytes, mode, dir_mode, &|| true)
    }));
    let open = |n: u8| {
        let saves = Arc::clone(&saves);
        with_catalog(dir.clone(), move |catalog| {
            let p = Open {
                cwd: "project".into(),
                tab: "tab".into(),
                input: Input {
                    label: Some("한글".into()),
                    ..Input::default()
                },
            };
            let page = Page {
                kind: Kind::Inline,
                target: String::new(),
                root: PathBuf::new(),
                entry: "index.html".into(),
                label: "Visual".into(),
                content: Some(vec![n]),
            };
            catalog.add(p, page, |file, bytes| saves.write(file, bytes, None, 0o777))
        })
    };
    for n in 1..=20 {
        open(n).await.unwrap();
    }
    let folder = with_catalog(dir.clone(), |c| Ok(c.dir.join(&c.records[0].id)))
        .await
        .unwrap();
    full.store(true, Ordering::SeqCst);
    assert!(matches!(open(21).await, Err(f) if f.message.starts_with("ENOSPC")));
    let v21 = with_catalog(dir.clone(), |c| Ok(serde_json::to_vec(&c.records).unwrap()))
        .await
        .unwrap();
    assert_eq!(fs::read(folder.join("v1.html")).unwrap(), [1]);
    assert!(matches!(open(22).await, Err(f) if f.message.starts_with("ENOSPC")));
    let v22 = with_catalog(dir.clone(), |c| Ok(serde_json::to_vec(&c.records).unwrap()))
        .await
        .unwrap();
    // The old completion cannot clean up behind a later open, even if its bytes are still on disk.
    fs::write(&history, &v21).unwrap();
    saved_after_retry(&history, &v21, &saves);
    assert!(folder.join("v1.html").exists());
    assert!(!saves.retry_once(&history));
    assert!(folder.join("v2.html").exists());
    fs::write(&history, &v22).unwrap();
    saved_after_retry(&history, &v22, &saves);
    assert!(folder.join("v1.html").exists());
    full.store(false, Ordering::SeqCst);
    assert!(saves.retry_once(&history));
    assert_eq!(fs::read(&history).unwrap(), v22);
    assert!(!folder.join("v1.html").exists());
    assert!(!folder.join("v2.html").exists());
    assert_eq!(fs::read(folder.join("v21.html")).unwrap(), [21]);
    assert_eq!(fs::read(folder.join("v22.html")).unwrap(), [22]);
    fs::remove_dir_all(dir).unwrap();
}

fn inline(n: u8) -> Page {
    Page {
        kind: Kind::Inline,
        target: String::new(),
        root: PathBuf::new(),
        entry: "index.html".into(),
        label: "Visual".into(),
        content: Some(vec![n]),
    }
}

#[test]
fn each_tab_keeps_its_own_visuals_and_no_more_than_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut catalog = Catalog {
        dir: dir.path().to_path_buf(),
        records: Vec::new(),
        tabs: HashMap::new(),
    };
    let open = |catalog: &mut Catalog, tab: &str, label: &str, visual: Option<String>, n: u8| {
        let p = Open {
            cwd: "project".into(),
            tab: tab.into(),
            input: Input {
                label: Some(label.into()),
                visual,
                ..Input::default()
            },
        };
        catalog
            .add(p, inline(n), |file, bytes| {
                write_atomic_if(file, bytes, None, 0o777, &|| true)
            })
            .map(|_| catalog.records[0].id.clone())
    };
    let chart = open(&mut catalog, "a", "Chart", None, 1).unwrap();
    assert_eq!(catalog.shown("a"), std::slice::from_ref(&chart));
    assert!(catalog.shown("b").is_empty());
    // Another tab's same label is a visual of its own; a version goes only to the tab's own.
    let other = open(&mut catalog, "b", "Chart", None, 1).unwrap();
    assert_ne!(other, chart);
    let fault = open(&mut catalog, "b", "Other", Some(chart.clone()), 2)
        .err()
        .unwrap();
    assert_eq!(fault.message, format!("No visual {chart} in this tab"));
    // "All visuals" adds one to a tab; an unknown id is refused.
    assert!(catalog.show("b".into(), chart.clone()));
    assert!(!catalog.show("b".into(), "0000000000000000".into()));
    assert_eq!(catalog.shown("b"), [other.clone(), chart.clone()]);
    assert_eq!(
        open(&mut catalog, "b", "Chart", Some(chart.clone()), 2).unwrap(),
        chart
    );
    catalog.hide("b", &other);
    assert_eq!(catalog.shown("b"), std::slice::from_ref(&chart));
    catalog.hide("b", &chart);
    assert!(!catalog.tabs.contains_key("b"));
    // A tab opens at most `TAB_VISUALS`; "All visuals" drops the tab's oldest instead.
    for n in 1..TAB_VISUALS {
        open(&mut catalog, "a", &format!("more {n}"), None, n as u8).unwrap();
    }
    let fault = open(&mut catalog, "a", "one too many", None, 9)
        .err()
        .unwrap();
    assert!(fault.message.contains("already shows 8 visuals"));
    assert!(catalog.show("a".into(), other.clone()));
    let shown = catalog.shown("a");
    assert_eq!(shown.len(), TAB_VISUALS);
    assert!(!shown.contains(&chart));
    assert_eq!(shown.last(), Some(&other));
}

#[test]
fn shows_a_kept_version_or_the_latest_with_its_encoded_page_address() {
    let mut record = Record {
        id: "0123456789abcdef".into(),
        label: "Chart".into(),
        kind: Kind::File,
        target: "/p/site/a b.html".into(),
        cwd: "/p".into(),
        root: PathBuf::from("/p"),
        entry: "site/a b#?.html".into(),
        created_at: 1,
        updated_at: 2,
        versions: [1, 2, 3]
            .map(|n| Version {
                version: n,
                created_at: n * 10,
                file: format!("v{n}.html"),
                hash: n.to_string(),
            })
            .into(),
        retired: Vec::new(),
    };
    let shown = display::shown(&record, Some(2));
    assert_eq!(shown["view"]["version"], 2);
    assert_eq!(
        shown["url"],
        "omp-visual://v2-0123456789abcdef/site/a%20b%23%3F.html"
    );
    assert_eq!(
        shown["view"]["versions"][0],
        serde_json::json!({"version": 1, "createdAt": 10})
    );
    // A version no longer kept shows the latest.
    assert_eq!(display::shown(&record, Some(99))["view"]["version"], 3);
    assert_eq!(display::shown(&record, None)["view"]["label"], "Chart");
    // A web visual loads its own address and has no version menu.
    record.kind = Kind::Url;
    record.target = "https://example.com/a".into();
    let web = display::shown(&record, None);
    assert_eq!(web["url"], "https://example.com/a");
    assert_eq!(web["view"]["versions"], serde_json::json!([]));
}

#[tokio::test]
async fn opens_take_their_turn_in_the_order_they_came() {
    let (first, first_done) = open_turn();
    let (second, second_done) = open_turn();
    let (third, _third_done) = open_turn();
    let mut second = second.unwrap();
    let mut third = third.unwrap();
    drop(first);
    assert!(second.try_recv().is_err(), "the second waits for the first");
    drop(first_done);
    assert!(second.await.is_err(), "the first ended (a dropped sender)");
    assert!(
        third.try_recv().is_err(),
        "the third still waits for the second"
    );
    drop(second_done);
    assert!(third.await.is_err());
}

#[tokio::test]
async fn prepare_tells_target_from_html_and_holds_the_limits() {
    let input = |target: Option<&str>, html: Option<String>| Input {
        target: target.map(str::to_owned),
        html,
        ..Input::default()
    };
    let message = |result: Result<Page, Fault>| result.err().map(|f| f.message);
    let either = Some("Give either target or html".to_owned());
    assert_eq!(message(input(None, None).prepare("/").await), either);
    assert_eq!(
        message(input(Some(""), Some(String::new())).prepare("/").await),
        either
    );
    assert_eq!(
        message(input(Some("a.html"), Some("<p>".into())).prepare("/").await),
        either
    );
    assert_eq!(
        message(
            input(None, Some(" ".repeat(super::super::MAX_HTML + 1)))
                .prepare("/")
                .await
        ),
        Some("html is larger than 2 MB".to_owned())
    );
    let inline = input(None, Some(" ".repeat(super::super::MAX_HTML)))
        .prepare("/")
        .await
        .unwrap();
    assert!(inline.kind == Kind::Inline && inline.label == "Visual");

    let web = input(Some("HTTPS://Example.com:443/a b"), None)
        .prepare("/")
        .await
        .unwrap();
    assert!(web.kind == Kind::Url && web.content.is_none());
    assert_eq!(
        (web.target.as_str(), web.label.as_str()),
        ("https://example.com/a%20b", "example.com")
    );
    let port = input(Some("http://localhost:3000"), None)
        .prepare("/")
        .await
        .unwrap();
    assert_eq!(
        (port.target.as_str(), port.label.as_str()),
        ("http://localhost:3000/", "localhost:3000")
    );
    assert_eq!(
        message(
            input(Some("https://me:pw@example.com/"), None)
                .prepare("/")
                .await
        ),
        Some("Not a web address the preview opens: https://me:pw@example.com/".to_owned())
    );

    let project = tempfile::tempdir().unwrap();
    let cwd = project.path().to_str().unwrap();
    fs::create_dir(project.path().join("site")).unwrap();
    fs::write(project.path().join("site/index.html"), "<p>").unwrap();
    let file = input(Some("./site/../site/index.html"), None)
        .prepare(cwd)
        .await
        .unwrap();
    assert!(file.kind == Kind::File && file.label == "index.html");
    assert_eq!(file.entry, "site/index.html");
    assert_eq!(file.content.as_deref(), Some(&b"<p>"[..]));
}

#[tokio::test]
async fn a_persons_open_is_the_agents_open_and_names_the_visual_to_reveal() {
    let _catalog = CATALOG_TESTS.lock().await;
    let mut nonce = [0; 8];
    crate::sys::random(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!("omp-visual-person-{}", crate::hex(&nonce)));
    let cwd = root.join("project");
    fs::create_dir_all(&cwd).unwrap();
    fs::write(cwd.join("index.html"), "<p>hi</p>").unwrap();
    let dir = root.join("visuals");
    let cwd_text = cwd.to_string_lossy().into_owned();
    let open = |file: &str| open_file(dir.clone(), "tab".into(), cwd_text.clone(), file);

    let first = open("index.html").await.unwrap().unwrap();
    assert!(valid_id(&first), "{first}");
    // The same file again is the same visual, as the agent's second open of it is.
    assert_eq!(open("index.html").await.unwrap().unwrap(), first);
    let shown = with_catalog(dir.clone(), |c| Ok(c.shown("tab").to_vec()))
        .await
        .unwrap();
    assert!(shown.contains(&first));
    // An empty target is the tool's refusal, not a visual.
    assert!(!matches!(open("").await, Ok(Ok(_))));
    // A file outside the folder is refused by the open's own checks.
    assert!(!matches!(open("../outside.html").await, Ok(Ok(_))));
    let _ = fs::remove_dir_all(&root);
}
