//! Independent bare repositories model an existing team repository and a
//! private destination created under the signed-in user's account.
use super::*;
use crate::home_repo::templates;
use std::fs;

struct Repositories {
    source: Arc<Remote>,
    target: Arc<Remote>,
    collision: bool,
    selections: AtomicUsize,
}

impl Provider for Repositories {
    fn identity(
        &self,
        name: &str,
        create: bool,
        background: bool,
        scope: Scope,
    ) -> Result<Identity> {
        if name == "sample/home" {
            assert!(!create);
            return self.source.identity(name, false, background, scope);
        }
        if self.collision && create && name == "home-home" {
            return Err(Error::RemoteRejected);
        }
        let short = if self.collision {
            "home-home-2"
        } else {
            "home-home"
        };
        let full = format!("me/{short}");
        if create {
            assert_eq!(name, short);
        } else {
            assert_eq!(name, full);
            if !self.target.created.load(Ordering::Acquire) {
                return Err(Error::Forbidden);
            }
        }
        let mut identity = self
            .target
            .identity("sample/home", create, background, scope)?;
        identity.repo.id = "43".into();
        identity.repo.repository = full;
        Ok(identity)
    }

    fn list(&self, page: u32, scope: Scope) -> Result<(Vec<Repository>, bool)> {
        self.source.list(page, scope)
    }

    fn url(&self, identity: &Identity) -> String {
        match identity.repo.id.as_str() {
            "42" => self.source.url(identity),
            "43" => self.target.url(identity),
            _ => panic!("unexpected repository"),
        }
    }
}

impl Repositories {
    fn new(collision: bool) -> Arc<Self> {
        Arc::new(Self {
            source: Remote::new(),
            target: Remote::new(),
            collision,
            selections: 0.into(),
        })
    }

    fn legacy(&self) -> PathBuf {
        let dir = editor(&self.source);
        fs::write(
            dir.join("private-screenshot.png"),
            b"\x89PNG\r\n\x1a\n\0pixels",
        )
        .unwrap();
        dir
    }

    fn device(self: &Arc<Self>, id: &str) -> Arc<HomeRepo> {
        let mut home = self.source.device(id);
        let state = Arc::get_mut(&mut home).unwrap();
        state.remote = self.clone();
        let previous = state.changed.clone();
        let pair = self.clone();
        state.changed = Arc::new(move |event| {
            if event["bindingChanged"] == true {
                pair.selections.fetch_add(1, Ordering::AcqRel);
            }
            previous(event);
        });
        home
    }

    async fn blocked(self: &Arc<Self>) -> Arc<HomeRepo> {
        let home = self.device(&"a".repeat(26));
        assert!(matches!(
            manage(&home, request("connect")).await,
            Err(Error::Firewall(_))
        ));
        assert!(home.active_binding().is_none());
        assert!(!self.target.created.load(Ordering::Acquire));
        assert_eq!(self.selections.load(Ordering::Acquire), 0);
        home
    }
}

fn request(op: &str) -> Value {
    json!({"op":op, "repository":"sample/home"})
}

#[tokio::test]
async fn organize_keeps_the_source_and_binds_only_the_sanitized_private_repository() {
    let pair = Repositories::new(false);
    let dir = pair.legacy();
    fs::write(dir.join("private-script.py"), "unpublished-script").unwrap();
    fs::write(dir.join("key.md"), "api_key=synthetic-private-only\n").unwrap();
    fs::write(
        dir.join("private-archive.json"),
        vec![b'x'; firewall::FILE_LIMIT + 1],
    )
    .unwrap();
    fs::write(
        dir.join("private-huge.md"),
        "oversized-note\n".repeat(20_000),
    )
    .unwrap();
    fs::write(
        dir.join("notes.md"),
        "---\npinned: true\ncustom_field: preserved-metadata\n---\n\
        # Rebuild\nCopied value: synthetic-private-only\nRun tests in /Users/private-user/src/parser.\n",
    )
    .unwrap();
    fs::write(
        dir.join("fix.md"),
        "# Recovery\nCopied value: synthetic-private-only\napi_key=synthetic-private-value\n\
        -----BEGIN PRIVATE KEY-----\nsynthetic-private-material\n-----END PRIVATE KEY-----\n\
        Restart the parser after updating the grammar.\n",
    )
    .unwrap();
    fs::create_dir(dir.join("projects")).unwrap();
    fs::write(dir.join("projects/intro.MARKDOWN"), "# Portable project\n").unwrap();
    fs::create_dir_all(dir.join("skills/legacy")).unwrap();
    fs::write(dir.join("skills/legacy/SKILL.md"), "# Legacy reference\n").unwrap();
    fs::write(dir.join("AGENTS.md"), "# Legacy instructions\n").unwrap();
    fs::write(dir.join(".gitignore"), "*.md\n").unwrap();
    push(&dir);
    let source = || {
        (
            pair.source.tip(),
            pair.source.server(&["ls-tree", "-r", "HEAD"]),
            pair.source.server(&["show-ref"]),
        )
    };
    let before = source();
    let home = pair.blocked().await;
    let result = manage(&home, request("organize")).await.unwrap();
    assert_eq!(
        manage(&home, request("organize")).await,
        Err(Error::RevisionConflict)
    );
    assert_eq!(source(), before);
    assert_eq!(pair.selections.load(Ordering::Acquire), 1);
    assert!(pair.target.created.load(Ordering::Acquire));
    assert!(pair.target.calls.load(Ordering::Acquire) >= 2);
    assert!(home.verified());
    assert_eq!(result["snapshot"]["sync"], "clean");
    assert_eq!(result["snapshot"]["indexReady"], true);
    assert_eq!(result["snapshot"]["head"], pair.target.tip());
    let status = read(&home, json!({"op":"status"})).await.unwrap();
    assert_eq!(status["repository"]["repository"], "me/home-home");
    assert_eq!(status["repository"]["private"], true);
    assert!(status["snapshot"].get("blocked").is_none());
    assert_eq!(status["snapshot"]["binding"], result["snapshot"]["binding"]);
    let tree = read(&home, json!({"op":"tree"})).await.unwrap();
    let pinned = tree["documents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|doc| doc["pinned"] == true)
        .unwrap();
    let note = read(&home, json!({"op":"document","path":pinned["path"]}))
        .await
        .unwrap();
    let markdown = note["markdown"].as_str().unwrap();
    assert!(markdown.contains("custom_field: preserved-metadata"));
    assert!(markdown.contains("src/parser"));
    let names = pair.target.server(&["ls-tree", "--name-only", "HEAD"]);
    for name in [
        "AGENTS.md",
        ".gitignore",
        "index.md",
        "projects",
        "decisions",
        "lessons",
        "playbooks",
        "skills",
        "references",
        "archive",
    ] {
        assert!(names.lines().any(|line| line == name), "missing {name}");
    }
    for edit in templates::seed()
        .into_iter()
        .filter(|e| e.path != "index.md")
    {
        assert_eq!(
            pair.target
                .server(&["show", &format!("HEAD:{}", edit.path)]),
            edit.text.unwrap().trim_end()
        );
    }
    assert_eq!(
        pair.target.server(&["show", "HEAD:projects/document-1.md"]),
        "# Portable project"
    );
    assert_eq!(
        pair.target.server(&["show", "HEAD:skills/document-1.md"]),
        "# Legacy reference"
    );
    assert!(
        !pair
            .target
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains("/SKILL.md")
    );
    let index = pair.target.server(&["show", "HEAD:index.md"]);
    assert!(index.contains("## Lessons\n\n- [Lessons](lessons/README.md)"));
    let references = pair.target.server(&["show", "HEAD:references/README.md"]);
    for n in 1..=2 {
        let name = format!("document-{n}.md");
        assert!(references.contains(&format!("]({name})")));
        assert!(
            !pair
                .target
                .server(&["show", &format!("HEAD:references/{name}")])
                .is_empty()
        );
    }
    let archive = pair.target.server(&["show", "HEAD:archive/README.md"]);
    assert!(archive.contains("](legacy-files.md)"));
    assert!(archive.contains("](document-1.md)"));
    let summary = pair
        .target
        .server(&["show", "HEAD:archive/legacy-files.md"]);
    // The legacy .gitignore, PNG and script are non-Markdown. Oversized
    // Markdown and JSON are counted once. A secret-only page is omitted.
    assert!(summary.contains("Non-Markdown files: 3"));
    assert!(summary.contains("Files over 256 KiB: 2"));
    assert!(summary.contains("Other excluded files: 1"));
    let published = pair.target.server(&["log", "--all", "-p"]);
    for marker in [
        "private-screenshot",
        "private-script",
        "unpublished-script",
        "private-archive",
        "private-huge",
        "oversized-note",
        "private-user",
        "synthetic-private",
        "PRIVATE KEY",
    ] {
        assert!(!published.contains(marker), "leaked {marker}");
    }
    assert!(published.contains("Restart the parser after updating the grammar."));
    let objects = pair.target.server(&[
        "cat-file",
        "--batch-all-objects",
        "--batch-check=%(objectname)",
    ]);
    assert!(!objects.contains(&before.0));
    assert!(!objects.contains(&pair.source.server(&["rev-parse", "HEAD:fix.md"])));

    // The existing authenticated peer exchange must select only the new ID.
    home.started.get_or_init(|| async {}).await;
    let (record, _) = home
        .exchange_binding(None, Arc::new(|| true))
        .await
        .unwrap();
    assert_eq!(record["state"]["repoId"], "43");
    assert!(!record.to_string().contains("sample/home"));
    let peer = pair.device(&"b".repeat(26));
    peer.started.get_or_init(|| async {}).await;
    assert!(
        peer.exchange_binding(Some(record), Arc::new(|| true))
            .await
            .unwrap()
            .1
    );
    assert!(peer.verified());
    assert_eq!(peer.active_binding(), home.active_binding());
    assert_eq!(source(), before);
    peer.scope.cancel();
    home.scope.cancel();
}

#[tokio::test]
async fn organize_retries_a_name_collision_and_checks_every_commit_of_a_large_import() {
    let pair = Repositories::new(true);
    let dir = pair.legacy();
    let mut expected = Vec::new();
    for i in 0..5 {
        let text = format!(
            "# Topic {i}\n\n{}End of topic {i}.",
            "Portable notes on parser recovery.\n".repeat(6400)
        );
        assert!(text.len() <= firewall::FILE_LIMIT && text.len() * 5 > firewall::BATCH_LIMIT);
        expected.push(firewall::blob(text.as_bytes()));
        fs::write(dir.join(format!("topic{i}.md")), text).unwrap();
    }
    push(&dir);
    let home = pair.blocked().await;
    manage(&home, request("organize")).await.unwrap();
    let binding = home.binding().unwrap();
    assert_eq!(binding.identity.repo.repository, "me/home-home-2");
    let history = pair.target.server(&["rev-list", "--reverse", "HEAD"]);
    assert!(history.lines().count() > 1);
    tokio::task::spawn_blocking(move || {
        let mut parent = None;
        for oid in history.lines() {
            binding.git.publication(parent, oid).unwrap();
            parent = Some(oid);
        }
        let tree = binding.git.tree(parent).unwrap();
        for blob in expected {
            assert!(tree.values().any(|id| id == &blob));
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn organize_rechecks_both_repositories_and_access_before_publishing() {
    enum Change {
        SourcePublic,
        SourceBecamePublic,
        TargetPublic,
        Account,
    }
    for change in [
        Change::SourcePublic,
        Change::SourceBecamePublic,
        Change::TargetPublic,
        Change::Account,
    ] {
        let pair = Repositories::new(false);
        let dir = pair.legacy();
        push(&dir);
        let before = pair.source.tip();
        let home = pair.blocked().await;
        let denied = home.request(
            Channel::Manage,
            request("organize"),
            Arc::new(|| false),
            None,
        );
        assert_eq!(denied.await, Err(Error::Forbidden));
        for field in ["ownerDevice", "binding"] {
            let mut targeted = request("organize");
            targeted[field] = json!(home.owner_device());
            assert_eq!(manage(&home, targeted).await, Err(Error::Forbidden));
        }
        assert!(!pair.target.created.load(Ordering::Acquire));
        match change {
            Change::SourcePublic => pair.source.public.store(true, Ordering::Release),
            Change::SourceBecamePublic => pair.source.switch_on.store(
                pair.source.calls.load(Ordering::Acquire) + 2,
                Ordering::Release,
            ),
            // Creation returns a private repository. Its next lookup is public.
            Change::TargetPublic => pair.target.switch_on.store(2, Ordering::Release),
            Change::Account => pair.target.account.store(2, Ordering::Release),
        }
        assert_eq!(
            manage(&home, request("organize")).await,
            Err(Error::Forbidden)
        );
        assert_eq!(
            pair.target.created.load(Ordering::Acquire),
            !matches!(change, Change::SourcePublic)
        );
        assert_eq!(pair.source.tip(), before);
        assert!(pair.target.server(&["branch", "--list"]).is_empty());
        assert!(home.active_binding().is_none());
        assert_eq!(pair.selections.load(Ordering::Acquire), 0);
    }
}

#[tokio::test]
async fn organize_never_overwrites_a_competing_first_push() {
    let pair = Repositories::new(false);
    push(&pair.legacy());
    let home = pair.blocked().await;
    let other = editor(&pair.target);
    fs::write(other.join("owner.md"), "# A different first commit").unwrap();
    push(&other);
    let first = pair.target.tip();
    assert_eq!(
        manage(&home, request("organize")).await,
        Err(Error::RevisionConflict)
    );
    assert_eq!(pair.target.tip(), first);
    assert!(home.active_binding().is_none());
    assert_eq!(pair.selections.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn organize_does_not_duplicate_a_compatible_repository() {
    let pair = Repositories::new(false);
    let dir = editor(&pair.source);
    fs::write(dir.join("guide.md"), "# Portable guide").unwrap();
    push(&dir);
    let before = pair.source.tip();
    let home = pair.device("a");
    assert_eq!(
        manage(&home, request("organize")).await,
        Err(Error::RevisionConflict)
    );
    assert!(!pair.target.created.load(Ordering::Acquire));
    assert_eq!(pair.source.tip(), before);
    assert!(home.active_binding().is_none());
    assert_eq!(pair.selections.load(Ordering::Acquire), 0);
}
