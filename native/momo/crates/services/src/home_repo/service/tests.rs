//! Real Git transports to local bare remotes. Only GitHub's identity and
//! visibility responses and the curator are substituted.
use super::*;
use crate::home_repo::{firewall, git::Prepared, inbox::Publication};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize};

fn git(at: &Path, args: &[&str]) -> String {
    let mut cmd = Command::new("git");
    for name in momo_base::run::GIT_SELECTOR_VARS {
        cmd.env_remove(name);
    }
    let result = cmd
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@localhost",
            "-c",
            "core.autocrlf=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout)
        .unwrap()
        .trim_end()
        .to_string()
}

struct Remote {
    dir: tempfile::TempDir,
    offline: AtomicBool,
    public: AtomicBool,
    switch_on: AtomicUsize,
    account: AtomicUsize,
    calls: AtomicUsize,
    created: AtomicBool,
}

impl Provider for Remote {
    fn identity(&self, name: &str, create: bool, _: bool, _: Scope) -> Result<Identity> {
        assert_eq!(name, "sample/home");
        if self.offline.load(Ordering::Acquire) {
            return Err(Error::Offline);
        }
        if self.account.load(Ordering::Acquire) == 0 {
            return Err(Error::AuthRequired);
        }
        if create {
            assert!(!self.created.swap(true, Ordering::AcqRel));
        }
        if self.calls.fetch_add(1, Ordering::AcqRel) + 1 == self.switch_on.load(Ordering::Acquire) {
            self.public.store(true, Ordering::Release);
        }
        Ok(Identity {
            account: self.account.load(Ordering::Acquire).to_string(),
            repo: Repository {
                id: "42".into(),
                repository: name.to_owned(),
                branch: "main".into(),
                private: !self.public.load(Ordering::Acquire),
            },
        })
    }
    fn list(&self, _: u32, _: Scope) -> Result<(Vec<Repository>, bool)> {
        Ok((Vec::new(), false))
    }
    fn url(&self, _: &Identity) -> String {
        self.dir
            .path()
            .join("server.git")
            .to_str()
            .unwrap()
            .to_owned()
    }
}

impl Remote {
    fn new() -> Arc<Self> {
        let dir = tempfile::tempdir().unwrap();
        HomeRepo::test_server(dir.path());
        Arc::new(Self {
            dir,
            offline: false.into(),
            public: false.into(),
            switch_on: 0.into(),
            account: 1.into(),
            calls: 0.into(),
            created: false.into(),
        })
    }
    fn server(&self, args: &[&str]) -> String {
        git(&self.dir.path().join("server.git"), args)
    }
    fn tip(&self) -> String {
        self.server(&["rev-parse", "HEAD"])
    }
    fn count(&self) -> String {
        self.server(&["rev-list", "--count", "HEAD"])
    }
    fn device(self: &Arc<Self>, name: &str) -> Arc<HomeRepo> {
        let mut home = HomeRepo::new(
            &self.dir.path().join(name),
            name.into(),
            Scope::detached(),
            Arc::new(|event| {
                assert!(
                    event == json!({"bindingChanged":true})
                        || event["binding"].as_str().is_some_and(|s| s.len() == 64)
                );
                assert!(event.get("markdown").is_none() && event.get("token").is_none());
            }),
        );
        Arc::get_mut(&mut home).unwrap().remote = self.clone();
        home
    }
    async fn connected(self: &Arc<Self>, name: &str) -> Arc<HomeRepo> {
        let home = self.device(name);
        manage(&home, json!({"op":"connect","repository":"sample/home"}))
            .await
            .unwrap();
        home
    }
    async fn restarted(self: &Arc<Self>, name: &str) -> Arc<HomeRepo> {
        let home = self.device(name);
        tokio::task::spawn_blocking(move || {
            home.restore().unwrap();
            home
        })
        .await
        .unwrap()
    }
}

fn editor(remote: &Remote) -> PathBuf {
    git(
        remote.dir.path(),
        &["clone", "--template=", "server.git", "editor"],
    );
    remote.dir.path().join("editor")
}

fn push(dir: &Path) {
    git(dir, &["add", "-f", "--", "."]);
    git(dir, &["commit", "-m", "Update documents"]);
    git(dir, &["push", "origin", "HEAD:refs/heads/main"]);
}

async fn read(home: &Arc<HomeRepo>, req: Value) -> Result<Value> {
    home.request(Channel::Read, req, Arc::new(|| true), None)
        .await
}

async fn manage(home: &Arc<HomeRepo>, req: Value) -> Result<Value> {
    home.request(Channel::Manage, req, Arc::new(|| true), None)
        .await
}

async fn sync(home: &Arc<HomeRepo>) -> Result<Value> {
    manage(home, json!({"op":"sync"})).await
}

async fn write(home: &Arc<HomeRepo>, req: Value) -> Result<Value> {
    home.request(Channel::Save, req, Arc::new(|| true), None)
        .await
}

async fn save(home: &Arc<HomeRepo>, path: &str, old: Option<&str>, text: &str) -> String {
    let result = write(
        home,
        json!({"opId":format!("{}-{}",path,firewall::blob(text.as_bytes())),
        "path":path,"markdown":text,"expectedBlob":old}),
    )
    .await
    .unwrap();
    let blob = result["blob"].as_str().unwrap().to_owned();
    assert_eq!(blob, firewall::blob(text.as_bytes()));
    blob
}

#[tokio::test]
async fn paired_selection_waits_for_login_across_restart_and_checks_local_identity_before_git() {
    let remote = Remote::new();
    let a = remote.connected(&"a".repeat(26)).await;
    let exchange = async |home: &Arc<HomeRepo>, incoming| {
        // The fixture restores explicitly. Keep polling out of the request count.
        home.started.get_or_init(|| async {}).await;
        home.exchange_binding(incoming, Arc::new(|| true)).await
    };
    let (record, _) = exchange(&a, None).await.unwrap();
    let b = remote.device(&"b".repeat(26));
    let mut wrong = record.clone();
    wrong["state"]["repoId"] = json!("43");
    wrong["state"]["binding"] = json!(Binding::repository_key("sample/home", "43", "1").unwrap());
    assert_eq!(exchange(&b, Some(wrong)).await, Err(Error::Forbidden));
    remote.public.store(true, Ordering::Release);
    assert_eq!(
        exchange(&b, Some(record.clone())).await,
        Err(Error::Forbidden)
    );
    assert!(!b.root.exists());
    remote.public.store(false, Ordering::Release);
    remote.account.store(0, Ordering::Release);
    assert_eq!(
        exchange(&b, Some(record.clone())).await.unwrap(),
        (record.clone(), true)
    );
    assert!(b.active_binding().is_none());
    b.scope.cancel();
    drop(b);
    let mut b = remote.device(&"b".repeat(26));
    let changed = Arc::new(Notify::new());
    let signal = changed.clone();
    Arc::get_mut(&mut b).unwrap().changed = Arc::new(move |event| {
        if event["bindingChanged"] == true {
            signal.notify_one();
        }
    });
    b.restore().unwrap();
    assert_eq!(b.pending_repository().as_deref(), Some("sample/home"));
    assert_eq!(b.tool_binding().err(), Some(AgentDenial::SignIn.into()));
    assert_eq!(b.agent_binding().err(), Some(Error::NotConnected));
    remote.account.store(2, Ordering::Release);
    b.github_authenticated();
    tokio::time::timeout(Duration::from_secs(30), changed.notified())
        .await
        .unwrap();
    assert_eq!(b.active_binding(), a.active_binding());
    assert_eq!(b.binding().unwrap().identity.account, "2");
    assert_eq!(b.pending_repository(), None);
    let calls = remote.calls.load(Ordering::Acquire);
    assert_eq!(
        exchange(&b, Some(record.clone())).await.unwrap(),
        (record.clone(), false)
    );
    assert_eq!(remote.calls.load(Ordering::Acquire), calls);
    manage(&b, json!({"op":"disconnect"})).await.unwrap();
    b.scope.cancel();
    let restarted = remote.restarted(&"b".repeat(26)).await;
    assert!(!exchange(&restarted, Some(record)).await.unwrap().1);
    assert!(restarted.active_binding().is_none());
    restarted.scope.cancel();
    a.scope.cancel();
}

#[tokio::test]
async fn ordinary_clone_remains_portable_and_index_is_disposable() {
    let remote = Remote::new();
    let a = remote.device("a");
    assert!(read(&a, json!({"op":"status"})).await.unwrap()["snapshot"].is_null());
    manage(&a, json!({"op":"create","repository":"sample/home"}))
        .await
        .unwrap();
    assert!(remote.created.load(Ordering::Acquire));
    assert_eq!(
        remote.server(&["ls-tree", "--name-only", "HEAD"]),
        ".gitignore\nAGENTS.md\nindex.md"
    );
    let first = remote.tip();
    let text = "---\ntitle: 빌드 절차\nunknown: preserve-me\n---\n# TestProject\n\n## Setup\n\nHTTPServerParser 시작하기 [[index]]\n";
    let path = "projects/notes.md";
    let blob = save(&a, path, None, text).await;
    let doc = json!({"op":"document","path":path});
    assert_eq!(read(&a, doc.clone()).await.unwrap()["markdown"], text);
    sync(&a).await.unwrap();
    assert_ne!(remote.tip(), first);
    assert_eq!(
        remote.server(&["show", "HEAD:projects/notes.md"]),
        text.trim_end()
    );
    assert_eq!(
        remote.server(&["ls-tree", "-r", "--name-only", "HEAD"]),
        ".gitignore\nAGENTS.md\nindex.md\nprojects/notes.md"
    );
    let dir = a.root.join(a.active_binding().unwrap());
    let index = dir.join("index.sqlite");
    assert!(dir.join("inbox.sqlite").is_file() && index.is_file());
    drop(a);
    std::fs::remove_file(index).unwrap();
    let a = remote.restarted("a").await;
    let found = read(&a, json!({"op":"search","query":"server parser"}))
        .await
        .unwrap();
    assert_eq!(found["hits"][0]["path"], path);
    assert_eq!(read(&a, doc).await.unwrap()["blob"], blob);
    assert!(
        read(&a, json!({"op":"links","path":"index.md"}))
            .await
            .unwrap()["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["source"] == path)
    );
    let b = remote.connected("b").await;
    assert_eq!(remote.count(), "2");
    assert_eq!(
        read(&b, json!({"op":"history"})).await.unwrap()["commits"][0]["oid"],
        remote.tip()
    );
    assert!(
        read(&a, json!({"op":"diff","oid":remote.tip()}))
            .await
            .unwrap()["diff"]
            .as_str()
            .unwrap()
            .contains("HTTPServerParser")
    );
}

#[tokio::test]
async fn connect_sync_and_publication_each_fail_closed_for_public_or_changed_accounts() {
    let remote = Remote::new();
    let home = remote.device("a");
    remote.public.store(true, Ordering::Release);
    assert_eq!(
        manage(&home, json!({"op":"connect","repository":"sample/home"})).await,
        Err(Error::Forbidden)
    );
    assert!(home.active_binding().is_none());
    assert!(remote.server(&["branch", "--list"]).is_empty());
    remote.public.store(false, Ordering::Release);
    manage(&home, json!({"op":"connect","repository":"sample/home"}))
        .await
        .unwrap();
    let original = remote.tip();
    save(&home, "a.md", None, "local").await;
    remote
        .switch_on
        .store(remote.calls.load(Ordering::Acquire) + 2, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::Forbidden));
    assert!(!home.verified());
    assert_eq!(remote.tip(), original);
    assert_eq!(
        read(&home, json!({"op":"document","path":"a.md"})).await,
        Err(Error::Forbidden)
    );
    assert_eq!(sync(&home).await, Err(Error::Forbidden));
    remote.public.store(false, Ordering::Release);
    remote.account.store(2, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::Forbidden));
    assert_eq!(remote.tip(), original);
    remote.account.store(1, Ordering::Release);
    sync(&home).await.unwrap();
    assert_eq!(remote.server(&["show", "HEAD:a.md"]), "local");
}

#[tokio::test]
async fn reconnecting_the_same_repository_never_restores_old_access() {
    let remote = Remote::new();
    let home = remote.device("a");
    let connect = json!({"op":"connect","repository":"sample/home"});
    let tree = json!({"op":"tree"});
    assert_eq!(read(&home, tree.clone()).await, Err(Error::NotConnected));
    assert_eq!(Error::NotConnected.code(), "not_connected");
    manage(&home, connect.clone()).await.unwrap();
    let grant = json!({"op":"grant","grant":{"read":true,"manage":true,"save":true}});
    home.request(
        Channel::Manage,
        grant,
        Arc::new(|| true),
        Some("peer".into()),
    )
    .await
    .unwrap();
    let (id, _, access) = home.agent_binding().unwrap();
    assert!(home.peer_grant(&id, "peer").read);
    assert!(access());
    manage(&home, json!({"op":"disconnect"})).await.unwrap();
    assert!(!access());
    assert_eq!(read(&home, tree.clone()).await, Err(Error::NotConnected));
    assert_eq!(sync(&home).await, Err(Error::NotConnected));
    assert_eq!(
        write(
            &home,
            json!({"opId":"edit","path":"old.md","expectedBlob":null,"markdown":"text"})
        )
        .await,
        Err(Error::NotConnected)
    );
    manage(&home, connect).await.unwrap();
    assert_eq!(home.active_binding().as_ref(), Some(&id));
    assert_eq!(home.peer_grant(&id, "peer"), HomeRepoGrant::default());
    assert_eq!(
        home.request(Channel::Read, tree.clone(), access, None)
            .await,
        Err(Error::Forbidden)
    );
    read(&home, tree).await.unwrap();
    assert_eq!(remote.count(), "1");
}

#[tokio::test]
async fn three_writers_rebase_then_show_conflicts_and_revert_without_rewriting_history() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let path = "shared.md";
    let original = "# Page\n\n## A\n\nfirst\n\n## B\n\nsecond\n";
    let base = save(&a, path, None, original).await;
    sync(&a).await.unwrap();
    let b = remote.connected("b").await;
    let c = remote.connected("c").await;
    let left = original.replace("first", "ONE");
    let right = original.replace("second", "TWO");
    save(&a, path, Some(&base), &left).await;
    save(&b, path, Some(&base), &right).await;
    save(&c, "c.md", None, "# Independent\n").await;
    let (one, two, three) = tokio::join!(sync(&a), sync(&b), sync(&c));
    one.unwrap();
    two.unwrap();
    three.unwrap();
    assert_eq!(remote.count(), "5");
    let merged = left.replace("second", "TWO");
    assert_eq!(
        remote.server(&["show", "HEAD:shared.md"]),
        merged.trim_end()
    );
    assert_eq!(remote.server(&["show", "HEAD:c.md"]), "# Independent");
    for device in [&a, &b, &c] {
        sync(device).await.unwrap();
    }
    let current = firewall::blob(merged.as_bytes());
    let mine = merged.replace("ONE", "A version");
    let theirs = merged.replace("ONE", "B version");
    save(&a, path, Some(&current), &theirs).await;
    let my_blob = save(&b, path, Some(&current), &mine).await;
    sync(&a).await.unwrap();
    let before = remote.tip();
    assert_eq!(sync(&b).await, Err(Error::RevisionConflict));
    let conflict = read(&b, json!({"op":"conflicts"})).await.unwrap();
    assert_eq!(
        conflict["conflicts"][0],
        json!({"base":merged,"local":mine,"remote":theirs,"path":path,"remoteHead":before})
    );
    assert_eq!(remote.tip(), before);
    let mut resolution =
        json!({"opId":"resolve","path":path,"expectedBlob":my_blob,"markdown":"Chosen version\n"});
    assert_eq!(
        write(&b, resolution.clone()).await,
        Err(Error::RevisionConflict)
    );
    resolution["remoteHead"] = json!(before);
    write(&b, resolution).await.unwrap();
    sync(&b).await.unwrap();
    let published = remote.tip();
    assert_eq!(remote.server(&["show", "HEAD:shared.md"]), "Chosen version");
    assert_eq!(
        manage(
            &b,
            json!({"op":"revert","oid":published,"expectedHead":before})
        )
        .await,
        Err(Error::RevisionConflict)
    );
    manage(
        &b,
        json!({"op":"revert","oid":published,"expectedHead":published}),
    )
    .await
    .unwrap();
    assert_eq!(remote.server(&["rev-parse", "HEAD^"]), published);
    assert_eq!(
        remote.server(&["show", "HEAD:shared.md"]),
        theirs.trim_end()
    );
    assert_eq!(remote.count(), "8");
    sync(&c).await.unwrap();
    assert_eq!(
        read(&c, json!({"op":"document","path":path}))
            .await
            .unwrap()["markdown"],
        theirs
    );
}

#[tokio::test]
async fn offline_create_edit_and_rename_refresh_the_index_without_moving_head() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let head = remote.tip();
    remote.offline.store(true, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::Offline));
    let status = read(&home, json!({"op":"status"})).await.unwrap();
    let mut generation = status["snapshot"]["generation"].as_u64().unwrap();
    let old = "lessons/local.md";
    let new = "lessons/renamed.md";
    let mut blob = Value::Null;
    for (step, path, text) in [
        ("create", old, "# Draft\n"),
        ("edit", old, "# Updated\n\n[[index]]\n"),
        ("rename", new, "# Updated\n\n[[index]]\n"),
    ] {
        let mut req = json!({"opId":step,"path":path,"expectedBlob":blob,"markdown":text});
        if step == "rename" {
            req["renameFrom"] = json!(old);
        }
        let saved = write(&home, req).await.unwrap();
        blob = saved["blob"].clone();
        let snapshot = &saved["snapshot"];
        assert_eq!(snapshot["head"], head);
        let next = snapshot["generation"].as_u64().unwrap();
        assert!(next > generation, "{step}");
        generation = next;
        let tree = read(&home, json!({"op":"tree","prefix":"lessons/"}))
            .await
            .unwrap();
        assert_eq!(tree["documents"].as_array().unwrap().len(), 1);
        assert_eq!(tree["documents"][0]["path"], path);
        assert_eq!(tree["documents"][0]["blob"], blob);
        let links = read(&home, json!({"op":"links","path":"index.md"}))
            .await
            .unwrap();
        let graph = read(&home, json!({"op":"graph"})).await.unwrap();
        for edges in [&links["backlinks"], &graph["edges"]] {
            let sources: Vec<_> = edges
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["target"] == "index.md")
                .filter_map(|e| e["source"].as_str())
                .filter(|source| source.starts_with("lessons/"))
                .collect();
            if step == "create" {
                assert!(sources.is_empty());
            } else {
                assert_eq!(sources, [path]);
            }
        }
    }
    assert_eq!(sync(&home).await, Err(Error::Offline));
    assert_eq!(remote.tip(), head);
    remote.offline.store(false, Ordering::Release);
    sync(&home).await.unwrap();
    assert_eq!(remote.count(), "2");
    assert_eq!(
        remote.server(&["ls-tree", "-r", "--name-only", "HEAD", "lessons/"]),
        new
    );
}

#[tokio::test]
async fn offline_save_and_unknown_push_survive_restart_even_after_another_writer() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    remote.offline.store(true, Ordering::Release);
    let request =
        json!({"opId":"offline","path":"lesson.md","expectedBlob":null,"markdown":"# Offline\n"});
    let result = write(&a, request.clone()).await.unwrap();
    assert_eq!(sync(&a).await, Err(Error::Offline));
    drop(a);
    let a = remote.restarted("a").await;
    assert_eq!(
        write(&a, request.clone()).await.unwrap()["blob"],
        result["blob"]
    );
    let mut mismatch = request.clone();
    mismatch["markdown"] = json!("Unrelated change");
    assert_eq!(write(&a, mismatch).await, Err(Error::RevisionConflict));
    remote.offline.store(false, Ordering::Release);
    // Stop immediately after the server took the push. No code was able to
    // persist the response or advance the local branch.
    let binding = a.binding().unwrap();
    let oid = tokio::task::spawn_blocking(move || {
        let mut state = binding.local.relock();
        let parent = binding.git.head().unwrap();
        let edits = state.inbox.edits().unwrap();
        let Prepared::Commit(oid) = binding
            .git
            .prepare(
                parent.as_deref(),
                parent.as_deref(),
                &edits,
                None,
                "Update knowledge documents",
            )
            .unwrap()
        else {
            panic!()
        };
        state
            .inbox
            .record(&Publication {
                oid: oid.clone(),
                parent,
                confirmed: false,
                origin: Default::default(),
                keys: Vec::new(),
                curator: None,
                edits,
            })
            .unwrap();
        binding.git.push(&oid).unwrap();
        oid
    })
    .await
    .unwrap();
    assert_eq!(remote.tip(), oid);
    // The response is still unknown. Even another edit on the same document
    // remains possible and must not be erased by the old confirmation.
    let draft = save(&a, "lesson.md", result["blob"].as_str(), "# First draft\n").await;
    let newer = save(&a, "lesson.md", Some(&draft), "# Newer edit\n").await;
    drop(a);
    let b = remote.connected("b").await;
    save(&b, "second.md", None, "Second").await;
    sync(&b).await.unwrap();
    let a = remote.restarted("a").await;
    let status = sync(&a).await.unwrap();
    assert_eq!(status["snapshot"]["head"], remote.tip());
    assert_eq!(status["snapshot"]["sync"], "clean");
    assert_eq!(write(&a, request).await.unwrap()["blob"], result["blob"]);
    assert_eq!(remote.count(), "4");
    assert_eq!(remote.server(&["rev-parse", "HEAD^^"]), oid);
    assert_eq!(remote.server(&["show", "HEAD:lesson.md"]), "# Newer edit");
    let rename = json!({"opId":"move","path":"docs/new.md","renameFrom":"lesson.md","expectedBlob":newer,"markdown":"# Moved\n"});
    write(&a, rename.clone()).await.unwrap();
    sync(&a).await.unwrap();
    write(&a, rename).await.unwrap();
    sync(&a).await.unwrap();
    assert_eq!(remote.count(), "5");
    assert_eq!(remote.server(&["show", "HEAD:docs/new.md"]), "# Moved");
    assert!(
        !remote
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains("lesson.md")
    );
}

#[tokio::test]
async fn only_the_binding_can_save_and_external_edits_and_staging_survive() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let dir = a.binding().unwrap().git.root.clone();
    let file = dir.join("work.md");
    let req = json!({"opId":"op","expectedBlob":null,"path":"work.md","markdown":"ok"});
    assert_eq!(
        a.request(Channel::Save, req.clone(), Arc::new(|| false), None)
            .await,
        Err(Error::Forbidden)
    );
    let mut other = req.clone();
    other["binding"] = json!("another");
    assert_eq!(write(&a, other).await, Err(Error::Forbidden));
    assert!(!file.exists());
    let mut forbidden = req.clone();
    for path in [
        ".momo/settings.md",
        "index.sqlite",
        "../escape.md",
        ".gitignore",
        "files/image.png",
        "files/script.py",
        "files/a.sh",
        ".git/refs/main.md",
    ] {
        forbidden["path"] = json!(path);
        let error = write(&a, forbidden.clone()).await.unwrap_err();
        assert!(error.blocked().is_some());
        assert_eq!(error.code(), "invalid_path");
    }
    forbidden["path"] = json!("work.md");
    forbidden["markdown"] = json!("https://editor:password@example.invalid/notes");
    assert_eq!(
        write(&a, forbidden.clone()).await,
        Err(firewall::Reason::Secret.at("work.md"))
    );
    forbidden["markdown"] = json!("a".repeat(firewall::FILE_LIMIT + 1));
    assert_eq!(
        write(&a, forbidden).await,
        Err(firewall::Reason::TooLarge.at("work.md"))
    );
    let mut missing = req.clone();
    missing.as_object_mut().unwrap().remove("expectedBlob");
    assert_eq!(write(&a, missing).await, Err(Error::InvalidPath));
    let saved = write(&a, req).await.unwrap();
    let stale = json!({"opId":"two","expectedBlob":null,"path":"work.md","markdown":"different"});
    assert_eq!(write(&a, stale).await, Err(Error::RevisionConflict));
    sync(&a).await.unwrap();
    let head = remote.tip();
    std::fs::write(&file, "User change").unwrap();
    git(&dir, &["add", "work.md"]);
    std::fs::write(&file, "Unsaved work").unwrap();
    assert_eq!(sync(&a).await, Err(Error::RevisionConflict));
    assert_eq!(remote.tip(), head);
    assert_eq!(git(&dir, &["show", ":work.md"]), "User change");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "Unsaved work");
    assert_eq!(write(&a,json!({"opId":"stale","expectedBlob":saved["blob"],"path":"work.md","markdown":"overwrite"})).await,Err(Error::RevisionConflict));
    assert_eq!(
        manage(&a, json!({"op":"disconnect"})).await.unwrap()["snapshot"],
        Value::Null
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "Unsaved work");
    assert_eq!(git(&dir, &["show", ":work.md"]), "User change");
}

mod curator;
mod diagnostics;
mod organize;

#[tokio::test]
async fn disk_full_retry_rechecks_permissions_and_external_edits_and_coalesces_saves() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let binding = home.binding().unwrap();
    let blob = save(&home, "original.md", None, "Owner").await;
    let original = binding.git.root.join("original.md");
    let request =
        |path: &str, op: &str| json!({"path":path,"opId":op,"markdown":op,"expectedBlob":null});
    // Exercise the exact retained requests after the low-level full-disk
    // failure. The atomic writer itself is fault-injected in firewall/tests.
    tokio::time::pause();
    let stale = home.retry_save(
        &binding,
        json!({"path":"original.md","expectedBlob":blob,"opId":"stale","markdown":"retry"}),
        Arc::new(|| true),
    );
    let revoked = home.retry_save(&binding, request("no.md", "denied"), Arc::new(|| false));
    let first = home.retry_save(&binding, request("new.md", "first"), Arc::new(|| true));
    let latest = home.retry_save(&binding, request("new.md", "latest"), Arc::new(|| true));
    std::fs::write(&original, "External editor").unwrap();
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(6)).await;
    for task in [first, latest, stale, revoked] {
        task.await.unwrap();
    }
    tokio::time::resume();
    assert!(binding.retries.relock().is_empty());
    assert!(!binding.git.root.join("no.md").exists());
    assert_eq!(
        std::fs::read_to_string(&original).unwrap(),
        "External editor"
    );
    assert_eq!(
        std::fs::read_to_string(binding.git.root.join("new.md")).unwrap(),
        "latest"
    );
    assert_eq!(remote.count(), "1");
}

#[tokio::test]
async fn reject_oversized_batches_and_redirected_git_before_publication() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let original = remote.tip();
    let line = "A standard example of Markdown.\n";
    let data = line.repeat(firewall::FILE_LIMIT / line.len());
    assert_eq!(data.len(), firewall::FILE_LIMIT);
    for index in 0..4 {
        save(&a, &format!("{index}.md"), None, &data).await;
    }
    assert_eq!(
        write(
            &a,
            json!({"opId":"oneMore","path":"extra.md","expectedBlob":null,"markdown":"x"})
        )
        .await,
        Err(firewall::Reason::BatchTooLarge.at("extra.md"))
    );
    let dir = a.binding().unwrap().git.root.clone();
    assert!(!dir.join("extra.md").exists());
    let found = read(
        &a,
        json!({"op":"search","query":"Markdown","automatic":true}),
    )
    .await
    .unwrap();
    let reference = found["hits"][0]["ref"].as_str().unwrap();
    git(&dir, &["config", "remote.origin.pushurl", "other.git"]);
    assert_eq!(sync(&a).await, Err(Error::Forbidden));
    assert!(!a.verified());
    assert_eq!(
        read(
            &a,
            json!({"op":"search","query":"Markdown","automatic":true})
        )
        .await,
        Err(Error::Forbidden)
    );
    assert_eq!(remote.tip(), original);
    git(&dir, &["config", "--unset", "remote.origin.pushurl"]);
    sync(&a).await.unwrap();
    assert!(a.verified());
    assert_eq!(
        read(&a, json!({"op":"section","ref":reference})).await,
        Err(Error::Forbidden)
    );
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn remote_objects_are_admitted_before_checkout_and_existing_layout_is_untouched() {
    let remote = Remote::new();
    let checkout = editor(&remote);
    let publish = |name: &str, data: &[u8]| {
        std::fs::write(checkout.join(name), data).unwrap();
        git(&checkout, &["add", "--", name]);
        git(&checkout, &["commit", "-m", "External update"]);
        git(&checkout, &["push", "origin", "HEAD:refs/heads/main"]);
    };
    publish("custom.md", b"# Existing");
    let home = remote.connected("a").await;
    assert_eq!(
        remote.server(&["ls-tree", "--name-only", "HEAD"]),
        "custom.md"
    );
    let prior = remote.tip();
    publish(
        "custom.md",
        b"---\npassword: fixture-pass-not-for-storage\n---\n",
    );
    assert_eq!(
        sync(&home).await,
        Err(firewall::Reason::Secret.at("custom.md"))
    );
    let dir = home.binding().unwrap().git.root.clone();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), prior);
    assert_eq!(
        std::fs::read_to_string(dir.join("custom.md")).unwrap(),
        "# Existing"
    );
    publish("custom.md", b"binary\0data");
    assert_eq!(
        sync(&home).await,
        Err(firewall::Reason::InvalidText.at("custom.md"))
    );
    publish("custom.md", &vec![b'x'; firewall::FILE_LIMIT + 1]);
    assert_eq!(
        sync(&home).await,
        Err(firewall::Reason::TooLarge.at("custom.md"))
    );
    publish("custom.md", b"# Safe");
    sync(&home).await.unwrap();
    assert_eq!(
        read(&home, json!({"op":"document","path":"custom.md"}))
            .await
            .unwrap()["markdown"],
        "# Safe"
    );
    assert_eq!(
        read(&home, json!({"op":"diff","oid":remote.tip()})).await,
        Err(Error::TooLarge)
    );
    publish("state.sqlite", b"Not Markdown");
    assert_eq!(
        sync(&home).await,
        Err(firewall::Reason::NotMarkdown.at("state.sqlite"))
    );
    assert!(!dir.join("state.sqlite").exists());
}

#[tokio::test]
async fn native_grants_are_scoped_to_the_binding_and_rechecked_during_publication() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let head = remote.tip();
    let binding = a.active_binding().unwrap();
    let key = "trusted-pairing-key";
    let mut grant =
        json!({"op":"grant","peer":"b","grant":{"read":true,"manage":true,"save":false}});
    assert_eq!(manage(&a, grant.clone()).await, Err(Error::Forbidden));
    a.request(
        Channel::Manage,
        grant.clone(),
        Arc::new(|| true),
        Some(key.into()),
    )
    .await
    .unwrap();
    assert!(a.peer_grant(&binding, key).read);
    assert!(!a.peer_grant("another", key).read);
    assert!(!a.peer_grant(&binding, "different-key").manage);
    save(&a, "work.md", None, "Pending").await;
    let revoke_at = remote.calls.load(Ordering::Acquire) + 2;
    let authority = {
        let remote = remote.clone();
        Arc::new(move || remote.calls.load(Ordering::Acquire) < revoke_at)
    };
    assert_eq!(
        a.request(Channel::Manage, json!({"op":"sync"}), authority, None)
            .await,
        Err(Error::Forbidden)
    );
    assert_eq!(remote.tip(), head);
    assert_eq!(
        read(&a, json!({"op":"document","path":"work.md"}))
            .await
            .unwrap()["markdown"],
        "Pending"
    );
    grant["grant"]["read"] = json!(false);
    grant["grant"]["manage"] = json!(false);
    // Even when the owner gets a persistence error, no in-flight call may
    // continue using the revoked rights. A failed expansion grants nothing.
    a.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .set_read_only(true);
    for read in [false, true] {
        let mut change = grant.clone();
        change["grant"]["read"] = json!(read);
        assert!(
            a.request(Channel::Manage, change, Arc::new(|| true), Some(key.into()))
                .await
                .is_err()
        );
        assert_eq!(a.peer_grant(&binding, key), HomeRepoGrant::default());
    }
    a.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .set_read_only(false);
    a.request(Channel::Manage, grant, Arc::new(|| true), Some(key.into()))
        .await
        .unwrap();
    assert_eq!(a.peer_grant(&binding, key), HomeRepoGrant::default());
    drop(a);
    let a = remote.restarted("a").await;
    assert!(!a.verified());
    assert_eq!(
        read(
            &a,
            json!({"op":"search","query":"Pending","automatic":true})
        )
        .await,
        Err(Error::Forbidden)
    );
    sync(&a).await.unwrap();
    assert_eq!(a.peer_grant(&binding, key), HomeRepoGrant::default());
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn offline_index_reconciles_external_edits_without_staging_or_publishing_them() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let root = a.binding().unwrap().git.root.clone();
    let head = remote.tip();
    let path = "external.md";
    std::fs::write(root.join(path), "# ExternalDocument\n\n검색 가능한 정보").unwrap();
    remote.offline.store(true, Ordering::Release);
    assert_eq!(sync(&a).await, Err(Error::Offline));
    assert_eq!(
        read(&a, json!({"op":"search","query":"검색"}))
            .await
            .unwrap()["hits"][0]["path"],
        path
    );
    remote.offline.store(false, Ordering::Release);
    assert_eq!(sync(&a).await, Err(Error::RevisionConflict));
    assert!(git(&root, &["diff", "--cached", "--name-only"]).is_empty());
    assert_eq!(remote.tip(), head);
}

#[tokio::test]
async fn denied_write_does_not_replay_or_block_an_unrelated_save() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let blob = save(&home, "guarded.md", None, "Keep this").await;
    sync(&home).await.unwrap();
    let binding = home.binding().unwrap();
    let file = binding.git.root.join("guarded.md");
    let permissions = file.metadata().unwrap().permissions();
    let mut locked = permissions.clone();
    locked.set_readonly(true);
    std::fs::set_permissions(&file, locked).unwrap();
    let edit =
        json!({"opId":"denied","path":"guarded.md","expectedBlob":blob,"markdown":"Rejected"});
    assert_eq!(
        write(&home, edit).await,
        Err(firewall::Reason::ReadOnly.at("guarded.md"))
    );
    let rename = json!({"opId":"move","renameFrom":"guarded.md","path":"another.md","expectedBlob":blob,"markdown":"Rejected"});
    assert_eq!(
        write(&home, rename).await,
        Err(firewall::Reason::ReadOnly.at("guarded.md"))
    );
    assert!(!binding.git.root.join("another.md").exists());
    assert!(!binding.local.relock().inbox.dirty().unwrap());
    save(&home, "other.md", None, "Allowed").await;
    std::fs::set_permissions(&file, permissions).unwrap();
    sync(&home).await.unwrap();
    assert_eq!(remote.server(&["show", "HEAD:guarded.md"]), "Keep this");
    assert_eq!(remote.server(&["show", "HEAD:other.md"]), "Allowed");
}

#[tokio::test]
async fn recovering_a_partial_rename_keeps_the_destination_and_competing_source() {
    use crate::home_repo::inbox::{Edit, Intent};
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let old = save(&home, "old.md", None, "Original").await;
    sync(&home).await.unwrap();
    let head = remote.tip();
    {
        let binding = home.binding().unwrap();
        let intent = Intent {
            op_id: "move".into(),
            fingerprint: "request".into(),
            writes: vec![
                (
                    None,
                    Edit {
                        path: "new.md".into(),
                        text: Some("Draft".into()),
                        resolved: None,
                    },
                ),
                (
                    Some(old),
                    Edit {
                        path: "old.md".into(),
                        text: None,
                        resolved: None,
                    },
                ),
            ],
        };
        binding
            .local
            .relock()
            .inbox
            .put("writing", &intent)
            .unwrap();
        // The process stops between writing the destination and removing the
        // source. A second editor then wins the source compare-and-swap.
        std::fs::write(binding.git.root.join("new.md"), "Draft").unwrap();
        std::fs::write(binding.git.root.join("old.md"), "External").unwrap();
    }
    drop(home);
    let home = remote.restarted("a").await;
    let conflicts = read(&home, json!({"op":"conflicts"})).await.unwrap();
    assert_eq!(
        conflicts["conflicts"],
        json!([{
            "path":"old.md","base":"Original","local":null,"remote":"External",
            "remoteHead":head,"workingTree":true
        }])
    );
    assert_eq!(sync(&home).await, Err(Error::RevisionConflict));
    assert_eq!(remote.tip(), head);
    save(&home, "other.md", None, "Later").await;
    assert_eq!(sync(&home).await, Err(Error::RevisionConflict));
    manage(&home, json!({"op":"disconnect"})).await.unwrap();
    drop(home);
    let home = remote.connected("a").await;
    assert_eq!(
        read(&home, json!({"op":"conflicts"})).await.unwrap(),
        conflicts
    );
    let current = firewall::blob(b"External");
    write(
        &home,
        json!({"opId":"resolve","path":"old.md","expectedBlob":current,
        "markdown":"External","remoteHead":head}),
    )
    .await
    .unwrap();
    sync(&home).await.unwrap();
    assert_eq!(remote.server(&["show", "HEAD:old.md"]), "External");
    assert_eq!(remote.server(&["show", "HEAD:new.md"]), "Draft");
    assert_eq!(remote.server(&["show", "HEAD:other.md"]), "Later");
    assert_eq!(remote.count(), "3");
}

#[tokio::test]
async fn startup_and_local_saves_publish_automatically_and_announce_clean_head() {
    let remote = Remote::new();
    let mut home = remote.device("a");
    let (send, mut receive) = tokio::sync::mpsc::unbounded_channel();
    Arc::get_mut(&mut home).unwrap().changed = Arc::new(move |event| {
        let _ = send.send(event);
    });
    home.start().await.unwrap();
    home.start().await.unwrap();
    manage(&home, json!({"op":"connect","repository":"sample/home"}))
        .await
        .unwrap();
    let original = remote.tip();
    save(&home, "auto.md", None, "Auto").await;
    let event = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let event = receive.recv().await.unwrap();
            if event["sync"] == "clean" && event["head"] != original {
                break event;
            }
        }
    })
    .await
    .unwrap();
    home.scope.cancel();
    assert_eq!(event["head"], remote.tip());
    assert_eq!(event["indexReady"], true);
    assert_eq!(remote.count(), "2");
    assert_eq!(remote.server(&["show", "HEAD:auto.md"]), "Auto");
}

#[tokio::test]
async fn an_upstream_patch_only_counts_as_applied_while_its_content_survives() {
    let remote = Remote::new();
    let offline = remote.connected("a").await;
    let path = "notes.md";
    let original = "# One\n\nFirst\n\n## Second\n\nLast\n";
    let base = save(&offline, path, None, original).await;
    sync(&offline).await.unwrap();
    let other = remote.connected("b").await;
    let concurrent = remote.connected("c").await;
    let edited = original.replace("First", "Offline");
    for device in [&offline, &other, &concurrent] {
        save(device, path, Some(&base), &edited).await;
    }
    sync(&other).await.unwrap();
    let equivalent = remote.tip();
    // A matching remote tree needs no extra publication.
    sync(&concurrent).await.unwrap();
    assert_eq!(remote.tip(), equivalent);
    assert_eq!(remote.count(), "3");

    // The offline device never saw the earlier publication. Git's patch-id
    // deduplication alone would silently replace its edit with the original.
    manage(
        &other,
        json!({"op":"revert","oid":equivalent,"expectedHead":equivalent}),
    )
    .await
    .unwrap();
    let second = original.replace("Last", "Independent");
    save(&other, path, Some(&base), &second).await;
    sync(&other).await.unwrap();
    let latest = remote.tip();
    sync(&offline).await.unwrap();
    let combined = edited.replace("Last", "Independent");
    assert_eq!(
        remote.server(&["show", "HEAD:notes.md"]),
        combined.trim_end()
    );
    assert_eq!(remote.server(&["rev-parse", "HEAD^"]), latest);
    assert_eq!(remote.count(), "6");
    assert_eq!(
        read(&offline, json!({"op":"document","path":path}))
            .await
            .unwrap()["markdown"],
        combined
    );
    sync(&offline).await.unwrap();
    assert_eq!(remote.count(), "6");
}

#[tokio::test]
async fn rebase_rechecks_the_combined_contents_without_publishing_or_losing_either_edit() {
    let half = "A standard example of Markdown.\n".repeat(4096);
    assert_eq!(half.len(), firewall::FILE_LIMIT / 2);
    for (first, last, expected) in [
        ("Authorization", ": Example", Error::SecretDetected),
        (half.as_str(), half.as_str(), Error::TooLarge),
    ] {
        let remote = Remote::new();
        let left = remote.connected("a").await;
        let path = "combined.md";
        let text = |a: &str, b: &str| format!("# Notes\n\n{a}\n\n\n\n{b}\n");
        let original = text("Heading", "Last");
        let base = save(&left, path, None, &original).await;
        sync(&left).await.unwrap();
        let right = remote.connected("b").await;
        let theirs = text(first, "Last");
        let mine = text("Heading", last);
        // Neither input alone violates the policy.
        save(&left, path, Some(&base), &theirs).await;
        save(&right, path, Some(&base), &mine).await;
        sync(&left).await.unwrap();
        let tip = remote.tip();
        let error = sync(&right).await.unwrap_err();
        assert_eq!(json!(error.blocked())["files"][0]["path"], path);
        assert_eq!(error.plain(), expected);
        assert_eq!(remote.tip(), tip);
        assert_eq!(
            remote.server(&["show", "HEAD:combined.md"]),
            theirs.trim_end()
        );
        assert_eq!(
            read(&right, json!({"op":"document","path":path}))
                .await
                .unwrap()["markdown"],
            mine
        );
        assert_eq!(
            right
                .binding()
                .unwrap()
                .local
                .relock()
                .inbox
                .edits()
                .unwrap()
                .len(),
            1
        );
    }
}

#[cfg(feature = "test-support")]
#[tokio::test]
async fn manually_driven_home_never_starts_a_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let remote = HomeRepo::test_server(dir.path());
    let home = HomeRepo::test_with_remote(&dir.path().join("a"), "a", &remote, Arc::default());
    home.start().await.unwrap();
    manage(&home, json!({"op":"connect","repository":"sample/home"}))
        .await
        .unwrap();
    assert!(home.binding().unwrap().watcher.relock().is_none());
}

#[test]
fn home_learning_retries_a_veto_that_failed_before_the_atomic_write() {
    let profile = tempfile::tempdir().unwrap();
    let open = || {
        HomeRepo::new(
            profile.path(),
            "a".into(),
            Scope::detached(),
            Arc::new(|_| {}),
        )
    };
    let home = open();
    let key = momo_base::sha256_hex(b"fixture");
    let path = home.root.join(format!("private-{key}.json"));
    std::fs::create_dir_all(&path).unwrap();
    assert!(home.session_private("fixture", Some(true)).is_err());
    std::fs::remove_dir(&path).unwrap();
    assert!(home.session_private("fixture", None).unwrap());
    assert!(open().session_private("fixture", None).unwrap());
    home.session_private("fixture", Some(false)).unwrap();
    assert!(!open().session_private("fixture", None).unwrap());
}

#[tokio::test]
async fn home_tool_denials_distinguish_sync_identity_and_index_without_granting_access() {
    let remote = Remote::new();
    drop(remote.connected("a").await);
    let home = remote.restarted("a").await;
    let denied = |why: AgentDenial| {
        assert_eq!(home.tool_binding().err(), Some(why.into()));
        assert_eq!(home.agent_binding().err(), Some(Error::Forbidden));
        assert_eq!(json!(Error::AgentDenied(why)), "forbidden");
    };
    denied(AgentDenial::FirstSync);
    remote.account.store(0, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::AuthRequired));
    denied(AgentDenial::SignIn);
    remote.account.store(2, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::Forbidden));
    denied(AgentDenial::Repository);
    remote.account.store(1, Ordering::Release);
    sync(&home).await.unwrap();
    let (id, _, access) = home.tool_binding().unwrap();
    let binding = home.binding().unwrap();
    binding.local.relock().index_ready = false;
    assert_eq!(
        home.tool_revision(&id, &access),
        Err(Error::IndexRebuilding)
    );
    let revoked: Authority = Arc::new(|| false);
    assert_eq!(home.tool_revision(&id, &revoked), Err(Error::Forbidden));
}
