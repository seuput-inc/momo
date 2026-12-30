use super::*;
use crate::agentctl::service::{
    Files,
    host::Caps,
    tests::{port_for, rig_with_port},
    tuning::Tuning,
};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct Fixture {
    pub(crate) home: Arc<HomeRepo>,
    pub(crate) public: Arc<AtomicBool>,
    pub(super) dir: tempfile::TempDir,
}

impl Fixture {
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let public = Arc::new(AtomicBool::new(false));
        let remote = HomeRepo::test_server(dir.path());
        let home = HomeRepo::test_with_remote(&dir.path().join("a"), "a", &remote, public.clone());
        let fixture = Self { dir, home, public };
        fixture
            .manage(json!({"op":"connect","repository":"sample/home"}))
            .await
            .unwrap();
        fixture
    }

    pub(crate) async fn save(&self, path: &str, text: &str) -> String {
        let result = self
            .home
            .request(
                Channel::Save,
                json!({
                    "opId":sha256_hex(format!("{path}\n{text}").as_bytes()),
                    "path":path, "markdown":text, "expectedBlob":null
                }),
                Arc::new(|| true),
                None,
            )
            .await
            .unwrap();
        result["blob"].as_str().unwrap().to_owned()
    }

    pub(crate) async fn reopen(&mut self) {
        self.home = HomeRepo::test_with_remote(
            &self.dir.path().join("a"),
            "a",
            &self.dir.path().join("server.git"),
            self.public.clone(),
        );
        self.manage(json!({"op":"connect","repository":"sample/home"}))
            .await
            .unwrap();
    }

    pub(crate) async fn manage(&self, req: Value) -> Result<Value> {
        self.home
            .request(Channel::Manage, req, Arc::new(|| true), None)
            .await
    }

    pub(crate) async fn read(&self, req: Value) -> Result<Value> {
        self.home
            .request(Channel::Read, req, Arc::new(|| true), None)
            .await
    }

    pub(crate) fn owner(&self) -> (AgentControl, ControlTab) {
        let (control, caller) = self.unbound_owner();
        control.connect_home_repo(self.home.clone(), None).unwrap();
        (control, caller)
    }

    pub(super) fn unbound_owner(&self) -> (AgentControl, ControlTab) {
        let cwd = self.dir.path().join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let (control, _) = rig_with_port(
            port_for(json!({
                "enabled":true, "windowOf":{"t":"1"},
                "tabs":[{"tabId":"t","laneTab":"lane","status":"ready",
                    "sessionPath":"s.jsonl", "sessionGeneration":1, "cwd":cwd,
                    "processTag":sha256_hex(cwd.as_os_str().as_encoded_bytes())}],
            })),
            Caps::default(),
            &Files {
                momo_home: Some(self.dir.path().to_owned()),
                ..Files::default()
            },
            Tuning::default(),
            |op, args| {
                Ok(match op {
                    "args.parse" => crate::agentctl::service::desktop::args::parse(args),
                    "command" if args["command"]["type"] == "get_settings" => {
                        json!({"success":true,"data":{"values":{"tools.approvalMode":"always-ask"}}})
                    }
                    "stored" => json!([]),
                    _ => Value::Null,
                })
            },
        );
        control.set_home_window(|win, _| (win > 0).then(|| win.to_string()));
        let caller = control.host.state().tabs[0].clone();
        (control, caller)
    }

    pub(crate) fn name_session(
        control: &AgentControl,
        handle: &crate::agent::ResumeHandle,
        seq: u64,
        generation: u64,
    ) -> ControlTab {
        let world = json!({
            "enabled":true, "windowOf":{"t":"1"},
            "tabs":[{"tabId":"t","laneTab":"lane","status":"ready",
                "sessionPath":handle.native_id, "sessionGeneration":generation,
                "nativeHandle":handle,"backend":handle.backend,"cwd":control.host.state().tabs[0].cwd,
                "processTag":control.host.state().tabs[0].process_tag}]
        });
        crate::ports::apply_state(control.host.port(), seq, &world.to_string()).unwrap();
        control.host.state().tabs[0].clone()
    }

    pub(crate) async fn access(&self) -> HomeAccess {
        let (control, caller) = self.owner();
        control.home_access(&caller).await.unwrap()
    }

    pub(crate) fn register_lane(
        control: &AgentControl,
        mut tab: ControlTab,
        lane: &str,
    ) -> impl Drop {
        struct Registration(u64);
        impl Drop for Registration {
            fn drop(&mut self) {
                crate::agentctl::service::test_unregister(self.0);
            }
        }
        tab.lane_tab = Some(lane.into());
        Self::update_tab(control, &tab);
        let id = control.host.port().id();
        crate::agentctl::service::test_register(id, control.clone());
        Registration(id)
    }

    fn update_tab(control: &AgentControl, caller: &ControlTab) {
        // ControlTab omits these host-only fields when serialized. Preserve
        // the live lane so only the workspace or visibility changes.
        let mut state = json!({"enabled":true,"windowOf":{"t":"1"},"tabs":[caller]});
        state["tabs"][0]["laneTab"] = json!(caller.lane_tab);
        state["tabs"][0]["sessionGeneration"] = json!(caller.session_generation);
        crate::ports::apply_state(control.host.port(), 2, &state.to_string()).unwrap();
    }

    pub(crate) async fn publish_due(&self) {
        let home = self.home.clone();
        tokio::task::spawn_blocking(move || home.test_background_sync())
            .await
            .unwrap()
            .unwrap();
    }

    pub(crate) fn server(&self, args: &[&str]) -> String {
        let mut git = std::process::Command::new("git");
        for var in momo_base::run::GIT_SELECTOR_VARS {
            git.env_remove(var);
        }
        let result = git
            .current_dir(self.dir.path().join("server.git"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    pub(crate) fn inbox_exists(&self) -> bool {
        self.dir
            .path()
            .join("a/home-repo")
            .join(self.home.active_binding().unwrap())
            .join("inbox.sqlite")
            .is_file()
    }
}

#[tokio::test]
async fn home_learning_project_titles_never_escape_through_the_shared_index() {
    let fixture = Fixture::new().await;
    let origin = fixture.access().await;
    let decision = super::super::work::skills::Completion::observation(
        "Problem: QuartzCursor repeats events on reconnect.\nDecision: Persist the cursor before acknowledging delivery.",
    )
    .unwrap_or_else(|_| panic!("expected a reusable design decision"));
    origin.observe_completion(decision).await.unwrap();
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    let index = fixture
        .read(json!({"op":"document","path":"index.md"}))
        .await
        .unwrap();
    assert!(index["markdown"].as_str().unwrap().contains("QuartzCursor"));
    let local = jit::search(&origin, "QuartzCursor", 5, false)
        .await
        .unwrap();
    assert!(local["hits"].as_array().unwrap().iter().any(|hit| {
        hit["path"]
            .as_str()
            .is_some_and(|path| path.starts_with("decisions/"))
    }));
    // Switch the live tab to an unrelated workspace. Neither a manual
    // search nor a backlink ticket should expose the aggregate document.
    let other = fixture.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    let mut caller = (*origin.caller).clone();
    caller.cwd = other.to_string_lossy().into_owned();
    Fixture::update_tab(&origin.control, &caller);
    let foreign = origin.control.home_access(&caller).await.unwrap();
    assert_ne!(foreign.project, origin.project);
    let results = jit::search(&foreign, "QuartzCursor", 5, false)
        .await
        .unwrap();
    assert!(!results.to_string().contains("QuartzCursor"));
    assert_eq!(
        foreign.metadata("index.md", None).await,
        Err(Error::Forbidden)
    );
}

#[tokio::test]
async fn home_learning_refuses_a_private_tab_even_if_it_was_visible_at_start() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    assert!((ctx.access)());
    let mut caller = (*ctx.caller).clone();
    caller.hidden = true;
    assert!(ctx.control.home_turn(&caller).is_err());
    Fixture::update_tab(&ctx.control, &caller);
    assert!(!(ctx.write)());
    assert!(!(ctx.access)());
    assert!(ctx.control.home_turn(&ctx.caller).is_err());
}

#[tokio::test]
async fn a_public_repository_invalidates_prepared_access_and_pending_writes() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    assert!((ctx.access)());
    fixture.public.store(true, Ordering::Release);
    assert!(fixture.manage(json!({"op":"sync"})).await.is_err());
    assert!(!(ctx.access)());
    assert_eq!(ctx.revision(), None);
    assert!(ctx.read(json!({"op":"tree"})).await.is_err());
    assert!(ctx.control.home_access(&ctx.caller).await.is_err());
}

#[test]
fn git_project_keys_are_host_scoped_and_do_not_expose_login_or_conflate_ports() {
    for remote in [
        "git@GitHub.com:Example/Repo.git",
        "ssh://git@github.com/Example/Repo.git",
        "https://user@github.com/example/repo.git/",
    ] {
        assert_eq!(
            hosted_project(remote).as_deref(),
            Some("github.com/example/repo")
        );
    }
    for remote in [
        "/work/example/repo",
        "https://example.invalid:8443/example/repo",
        "https://github.com/example/repo?name=other",
        "git@example.invalid:../other/repo",
    ] {
        assert_eq!(hosted_project(remote), None);
    }
    assert_ne!(
        hosted_project("git@example.invalid:example/Repo.git"),
        hosted_project("git@example.invalid:example/repo.git")
    );
}

#[tokio::test]
async fn external_home_reads_are_bound_to_one_local_connection_and_private_binding() {
    let fixture = Fixture::new().await;
    fixture
        .save("lessons/one.md", "# One\nCitrineRegression private note.\n")
        .await;
    fixture
        .save("lessons/two.md", "# Two\nSee [[lessons/one]].\n")
        .await;
    fixture.manage(json!({"op":"sync"})).await.unwrap();
    let id = "outside:home.mcp#1";
    let other = "outside:home.mcp#2";
    let ordinary = "outside:home-mcp#1";
    let caller = json!({"cwd":fixture.dir.path()});
    let (ctl, _) = rig_with_port(
        port_for(json!({"enabled":true, "outsideWindow":"1",
            "outsideCallers":{(id):caller,(other):caller,(ordinary):caller}})),
        Caps::default(),
        &Files {
            momo_home: Some(fixture.dir.path().to_owned()),
            ..Files::default()
        },
        Tuning::default(),
        |op, args| {
            Ok(match op {
                "args.parse" => crate::agentctl::service::desktop::args::parse(args),
                _ => Value::Null,
            })
        },
    );
    ctl.set_home_window(|win, write| (win == 1 && !write).then(|| win.to_string()));
    let search = |who| {
        ctl.run(
            who,
            "momo_home_search",
            json!({"query":"CitrineRegression"}),
            None,
        )
    };
    assert!(search(id).await.is_error);
    ctl.connect_home_repo(fixture.home.clone(), None).unwrap();
    assert!(search(ordinary).await.is_error);
    let result = search(id).await;
    assert!(!result.is_error, "{}", result.text);
    let hits: Value = serde_json::from_str(&result.text).unwrap();
    let args = json!({"ref":hits["hits"][0]["ref"]});
    let read = |who| ctl.run(who, "momo_home_read", args.clone(), None);
    assert!(read(id).await.text.contains("private note"));
    assert!(read(other).await.is_error);
    let links = ctl.run(id, "momo_home_links", args, None).await;
    let graph: Value = serde_json::from_str(&links.text).unwrap();
    assert_eq!(graph["backlinks"].as_array().unwrap().len(), 1);
    let external = ctl.host.state().outside_caller(id).unwrap();
    assert!(ctl.home_access(&external).await.is_err());
    assert!(window(&ctl, &external, true).is_none());
    fixture.public.store(true, Ordering::Release);
    assert!(fixture.manage(json!({"op":"sync"})).await.is_err());
    assert!(search(id).await.is_error);
}

#[tokio::test]
async fn home_learning_before_first_connection_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let public = Arc::new(AtomicBool::new(false));
    let remote = HomeRepo::test_server(dir.path());
    let home = HomeRepo::test_with_remote(&dir.path().join("a"), "a", &remote, public.clone());
    let mut fixture = Fixture { dir, home, public };
    assert!(fixture.home.active_binding().is_none());
    {
        let (control, tab) = fixture.owner();
        let lane = "pre-connection";
        let _registration = Fixture::register_lane(&control, tab.clone(), lane);
        let mut privacy = SessionPrivacy::default();
        privacy.request(lane, Some(true));
        privacy.stock_named(tab.session_path.as_deref().unwrap());
        assert!(!privacy.waiting());
    }
    fixture.reopen().await;
    let (control, tab) = fixture.owner();
    assert!(
        control
            .home_turn(&tab)
            .unwrap()
            .session_private(None)
            .unwrap()
    );
}

#[tokio::test]
async fn home_project_diagnostics_keep_paths_and_git_errors_out_of_logs_and_replies() {
    use momo_base::server::Fault;

    let check = |diagnostic, stage: &str, kind: &str| {
        let mut log = Vec::new();
        let denial = report_project_failure(diagnostic, &mut log);
        assert_eq!(
            failure(denial),
            "Private Home unavailable (project_unavailable) Reopen the project in an accessible folder."
        );
        let line = String::from_utf8(log).unwrap();
        let prefix = format!("[home-project] stage={stage} kind={kind} elapsed_ms=");
        let elapsed = line
            .strip_prefix(&prefix)
            .unwrap()
            .strip_suffix('\n')
            .unwrap();
        assert!(!elapsed.is_empty() && elapsed.bytes().all(|b| b.is_ascii_digit()));
    };

    check(
        check_cwd("private-folder").unwrap_err(),
        "cwd",
        "not_absolute",
    );
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("private-folder");
    check(
        project(missing.to_str().unwrap(), "private-device")
            .await
            .unwrap_err(),
        "canonicalize",
        "not_found",
    );
    for (code, kind) in [
        ("git_timeout", "timeout"),
        ("spawn_failed", "spawn_failed"),
        ("cancelled", "cancelled"),
        ("unknown-private-code", "internal"),
    ] {
        let fault = Fault::new(code, "private-folder\nprivate-account/private-repo token");
        for stage in ["git_config", "git_discovery"] {
            check(
                ProjectFailure::git(stage, &fault, Instant::now()),
                stage,
                kind,
            );
        }
    }
    let diagnostic = ProjectFailure::new("git_lookup", "unavailable", Instant::now());
    // An exhausted writer must still produce the same denial.
    let mut full = [0u8; 0];
    assert!(matches!(
        report_project_failure(diagnostic, &mut full[..]),
        Error::AgentDenied(AgentDenial::Project)
    ));
}

#[tokio::test]
async fn home_tool_denials_match_recall_without_exposing_private_state() {
    let fixture = Fixture::new().await;
    let (ctl, mut tab) = fixture.owner();
    let check = async |code: &str| {
        let out = ctl
            .run("t", "momo_home_search", json!({"insights":true}), None)
            .await;
        assert!(out.is_error && out.text.contains(code), "{}", out.text);
        assert!(!out.text.contains("sample/home") && !out.text.contains("private-folder"));
        let recalled = ctl
            .run(
                "t",
                "momo_recall",
                json!({"query":"citrine","include_home":true}),
                None,
            )
            .await;
        assert!(!recalled.is_error, "{}", recalled.text);
        let row: Value = serde_json::from_str(&recalled.text).unwrap();
        assert_eq!(row["hits"], json!([]));
        assert_eq!(row["notes"], json!([out.text]));
    };
    for (name, args) in [
        ("momo_home_search", json!({"insights":false})),
        ("momo_home_read", json!({"ref":"private-folder"})),
        ("momo_home_links", json!({})),
        ("momo_home_propose", json!({"path":"private-folder"})),
        ("momo_recall", json!({"include_home":true})),
    ] {
        let out = ctl.run("t", name, args, None).await;
        assert!(
            out.is_error
                && out.text.contains("invalid_arguments")
                && !out.text.contains("private-folder"),
            "{}",
            out.text
        );
    }
    tab.cwd = fixture
        .dir
        .path()
        .join("private-folder")
        .to_str()
        .unwrap()
        .into();
    Fixture::update_tab(&ctl, &tab);
    check("project_unavailable").await;
    fixture.public.store(true, Ordering::Release);
    assert!(fixture.manage(json!({"op":"sync"})).await.is_err());
    check("repository_unverified").await;
    for (seq, win, hidden) in [(3, "1", true), (4, "-4", false)] {
        let state = json!({"enabled":true,"windowOf":{"t":win},"tabs":[{
            "tabId":"t","laneTab":"lane","status":"ready","sessionPath":"s.jsonl",
            "sessionGeneration":1,"cwd":tab.cwd,"hidden":hidden
        }]});
        crate::ports::apply_state(ctl.host.port(), seq, &state.to_string()).unwrap();
        check("forbidden").await;
    }
    ctl.host.port().close();
}

#[cfg(unix)]
#[tokio::test]
async fn home_search_outside_git_survives_slow_config() {
    // Give only this test a slow git. The fixture's own repository uses the real one.
    const CHILD: &str = "MOMO_TEST_HOME_SLOW_CONFIG";
    if std::env::var_os(CHILD).is_none() {
        let bin = tempfile::tempdir().unwrap();
        momo_base::test_script::write_script(
            bin.path(),
            "git",
            r#"#!/bin/sh
case "$*" in
    *"config --local --no-includes --get remote.origin.url")
        if test -f slow-config; then
            touch git-started
            exec sleep 30
        fi ;;
esac
PATH=${PATH#*:}
exec git "$@"
"#,
        );
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        for key in momo_base::run::GIT_SELECTOR_VARS {
            child.env_remove(key);
        }
        let output = child
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    bin.path().display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let fixture = Fixture::new().await;
    let (ctl, tab) = fixture.owner();
    let cwd = Path::new(&tab.cwd);
    let local = cwd.canonicalize().unwrap();
    let digest = sha256_hex(&serde_json::to_vec(&(fixture.home.owner_device(), local)).unwrap());
    let id = format!("local-{}", digest_label(&digest[..32]));
    fixture
        .save(
            "lessons/local.md",
            &format!("---\napplies_to: [project/{id}]\n---\n# QuartzCitrine\nLocal lesson.\n"),
        )
        .await;
    fixture
        .save(
            "lessons/other.md",
            "---\napplies_to: [project/other]\n---\n# QuartzCitrine\nOther lesson.\n",
        )
        .await;
    fixture.manage(json!({"op":"sync"})).await.unwrap();
    std::fs::write(cwd.join("slow-config"), "").unwrap();
    for _ in 0..2 {
        let out = ctl
            .run(
                "t",
                "momo_home_search",
                json!({"query":"QuartzCitrine"}),
                None,
            )
            .await;
        assert!(!out.is_error, "{}", out.text);
        let hits: Value = serde_json::from_str(&out.text).unwrap();
        assert_eq!(hits["hits"].as_array().unwrap().len(), 1, "{hits}");
        let args = json!({"ref":hits["hits"][0]["ref"]});
        let read = ctl.run("t", "momo_home_read", args, None).await;
        assert!(read.text.contains("Local lesson."), "{}", read.text);
    }
    assert!(!cwd.join("git-started").exists());
    // A possible repository must still run Git. A timeout must never
    // grant a fallback to the local scope, even after a successful search.
    std::fs::create_dir(cwd.join(".git")).unwrap();
    let error = project(&tab.cwd, fixture.home.owner_device())
        .await
        .unwrap_err();
    let log = error.to_string();
    assert!(
        log.starts_with("stage=git_config kind=timeout elapsed_ms="),
        "{log}"
    );
    let fields = log
        .split_whitespace()
        .skip(2)
        .map(|s| {
            let (key, value) = s.split_once('=').unwrap();
            value.parse::<u64>().unwrap();
            key
        })
        .collect::<Vec<_>>();
    assert_eq!(
        fields,
        [
            "elapsed_ms",
            "queue_ms",
            "start_ms",
            "run_ms",
            "stop_ms",
            "drain_ms"
        ]
    );
    assert!(cwd.join("git-started").exists());
    assert!(matches!(
        deny_project(error),
        Error::AgentDenied(AgentDenial::Project)
    ));
    ctl.host.port().close();
}

#[tokio::test]
async fn home_project_rechecks_ancestors_origin_and_linked_worktrees() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("checkout");
    let nested = root.join("한글");
    std::fs::create_dir_all(&nested).unwrap();
    let identify = async |path: &Path| project(path.to_str().unwrap(), "device").await.unwrap().0;
    let git = |cwd: &Path, args: &[&str]| {
        let mut cmd = std::process::Command::new("git");
        for key in momo_base::run::GIT_SELECTOR_VARS {
            cmd.env_remove(key);
        }
        let result = cmd
            .current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", dir.path().join("empty"))
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}");
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };
    let local = identify(&nested).await;
    assert!(local.starts_with("local-"));
    git(&root, &["init", "-b", "main"]);
    let no_remote = identify(&nested).await;
    assert_ne!(no_remote, local);
    assert_eq!(no_remote, identify(&root).await);
    let one = "https://github.com/sample/one.git";
    let two = "https://github.com/sample/two.git";
    git(&root, &["config", "remote.origin.url", one]);
    assert_eq!(identify(&nested).await, "github.com/sample/one");
    git(&root, &["config", "remote.origin.url", two]);
    assert_eq!(identify(&nested).await, "github.com/sample/two");
    git(&root, &["commit", "--allow-empty", "-m", "fixture"]);
    git(&root, &["worktree", "add", "--detach", "../linked"]);
    let linked = dir.path().join("linked");
    git(&root, &["config", "extensions.worktreeConfig", "true"]);
    git(&linked, &["config", "--worktree", "remote.origin.url", one]);
    let expected = git(
        &linked,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get",
            "remote.origin.url",
        ],
    );
    assert_eq!(identify(&linked).await, hosted_project(&expected).unwrap());
    git(&linked, &["config", "--worktree", "remote.origin.url", two]);
    assert_eq!(identify(&linked).await, "github.com/sample/two");
    std::fs::rename(root.join(".git"), dir.path().join("old")).unwrap();
    assert_eq!(identify(&nested).await, local);
    git(&root, &["init", "-b", "main"]);
    git(&root, &["config", "remote.origin.url", one]);
    assert_eq!(identify(&nested).await, "github.com/sample/one");
    let bare = dir.path().join("bare.git");
    git(dir.path(), &["init", "--bare", "bare.git"]);
    git(&bare, &["config", "remote.origin.url", two]);
    assert_eq!(identify(&bare).await, "github.com/sample/two");
}
