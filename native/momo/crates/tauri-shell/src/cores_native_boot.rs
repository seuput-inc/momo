//! B4's (#361) Node-free core boot, with the default desktop: the real `momo-core` started by `cores::start_own`
//! (the shell's generation, private clients endpoint and environment), `core_ipc` connecting with `IPC_POLICY`'s
//! directions (`ipc_router::route_core`) and `<userData>`, a core channel answered from that profile, no Node anywhere
//! in the core's process tree, and `cores::end_all` leaving no core, no endpoint folder and no running generation.
//!
//! It needs a built `momo-core`, so it is `#[ignore]`d in the plain `cargo test`. Run it with
//! `cargo test --manifest-path native/momo/crates/tauri-shell/Cargo.toml -- --ignored native_core_boot`
//! after `bun run build:native` (`.cache/momo-bin/<platform>-<arch>/momo-core`, `cores::core_binary`), or with
//! `MOMO_CORE_BIN` naming one (`cargo build -p momo-core` in `native/momo` puts it in `target/debug`).
//! Run it on its own, as that filter does: it drives the process-wide `core_ipc` and the close prefs `last_close`
//! reads through the real core's `prefs.watch`, which tests that assume no core ever answered (`last_close`'s
//! "before the first read") must not share a process with.

use super::*;
use crate::core_ipc;
use crate::ipc_router::{self, Caller, Dir};
use std::process::Command;
use std::sync::mpsc;

const BOOT: Duration = Duration::from_secs(60);

/// The repository the shell's crate is in (`native/momo/crates/tauri-shell`).
fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

/// `MOMO_CORE_BIN`, else where the app looks for it in a checkout (`core_binary`), else the native workspace's builds.
fn momo_core() -> PathBuf {
    if let Some(binary) = std::env::var_os("MOMO_CORE_BIN") {
        return PathBuf::from(binary);
    }
    let file = if cfg!(windows) {
        "momo-core.exe"
    } else {
        "momo-core"
    };
    let target = repo().join("native/momo/target");
    [
        core_binary(&repo().join("resources"), false),
        target.join("release").join(file),
        target.join("debug").join(file),
    ]
    .into_iter()
    .find(|binary| binary.is_file())
    .unwrap_or_else(|| {
        panic!("no momo-core: run `bun run build:native` or `cargo build -p momo-core`, or set MOMO_CORE_BIN")
    })
}

/// Every process now running as `(pid, parent, program)`.
fn processes() -> Vec<(u32, u32, String)> {
    if cfg!(windows) {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId) $($_.Name)\" }",
            ])
            .output()
            .expect("list processes");
        return parse_processes(&String::from_utf8_lossy(&out.stdout));
    }
    let out = Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,comm="])
        .output()
        .expect("list processes");
    parse_processes(&String::from_utf8_lossy(&out.stdout))
}

fn parse_processes(listing: &str) -> Vec<(u32, u32, String)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let program = fields.collect::<Vec<_>>().join(" ");
            Some((pid, parent, program))
        })
        .collect()
}

/// `root` and everything it runs, by program.
fn tree(root: u32) -> Vec<(u32, String)> {
    let all = processes();
    let mut found = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for (pid, ppid, program) in &all {
            if *pid == parent && found.iter().all(|(seen, _)| seen != pid) {
                found.push((*pid, program.clone()));
            }
            if *ppid == parent && *pid != parent {
                parents.push(*pid);
            }
        }
    }
    found
}

/// A program that is Node: `node`, `node.exe` or a path ending in either (not Bun, not a WebView helper).
fn is_node(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.eq_ignore_ascii_case("node") || name.eq_ignore_ascii_case("node.exe")
}

fn alive(pid: u32) -> bool {
    processes().iter().any(|(running, _, _)| *running == pid)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + BOOT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn caller() -> Caller {
    Caller::Main {
        key: "native-core-boot".into(),
        window: None,
        conn_id: None,
        device_id: None,
        schedule_reservation_id: None,
        native_window: None,
    }
}

#[test]
fn node_program_names_are_told_from_bun_and_web_view_helpers() {
    assert!(is_node("node"));
    assert!(is_node("/usr/local/bin/node"));
    assert!(is_node(r"C:\Program Files\nodejs\node.exe"));
    assert!(!is_node("bun"));
    assert!(!is_node("momo-core"));
    assert!(!is_node("msedgewebview2.exe"));
    assert!(!is_node("com.apple.WebKit.WebContent"));
    assert_eq!(
        parse_processes("  1   0 launchd\n 42  1 /usr/bin/node x.js\nbad\n"),
        vec![
            (1, 0, "launchd".to_owned()),
            (42, 1, "/usr/bin/node x.js".to_owned())
        ]
    );
}

#[test]
#[ignore = "needs a built momo-core (bun run build:native, or MOMO_CORE_BIN)"]
fn native_core_boot_answers_from_the_profile_and_ends_without_node() {
    let binary = momo_core();
    let profile = tempfile::tempdir().expect("profile");
    let user_data = profile.path().join("userData");
    std::fs::create_dir_all(&user_data).expect("userData");
    std::fs::write(
        user_data.join("prefs.json"),
        r#"{"nativeCoreBootProbe":"no-node"}"#,
    )
    .expect("prefs.json");

    // As the app starts a profile that is not the person's own: the core reads none of their sign-ins or usage.
    let private = PrivateProfile::of(&user_data, Path::new("own"), None);

    // Launch order without Node: the shell's own policy and `<userData>` first, then the core.
    ipc_router::route_core(&user_data);
    let (answer, answered_start) = mpsc::channel();
    let generation = start_own(
        &binary,
        profile.path(),
        &user_data,
        private.as_ref(),
        Box::new(move |result| {
            let _ = answer.send(result);
        }),
    )
    .expect("start_own asks for a core");
    assert!(generation >= OWN_GENERATIONS, "the shell's own generation");
    let started = answered_start
        .recv_timeout(BOOT)
        .expect("core.start answered")
        .unwrap_or_else(|error| panic!("{} did not start: {error:?}", binary.display()));
    let pid = u32::try_from(started["pid"].as_u64().expect("pid")).expect("pid");
    let folder = OWN_PLACES
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|places| places.get(&generation).cloned());
    if cfg!(unix) {
        assert!(
            folder.as_ref().is_some_and(|folder| folder.is_dir()),
            "the clients endpoint's private folder"
        );
    }

    // A core channel, held while `ipc.start` runs, answered from the profile `route_core` named.
    let pending = core_ipc::start_call(
        &caller(),
        Dir::Invoke,
        "prefs:get",
        &json!([{ "key": "nativeCoreBootProbe" }]),
    )
    .expect("a call to the starting core is held");
    assert_eq!(pending.blocking_wait_for(BOOT), Ok(Some(json!("no-node"))));
    // `ipc.start` answered: the restart rule counts this start as a good one.
    assert_eq!(own_restarts().current, Some((generation, true)));
    assert_eq!(own_restarts().failed, 0);

    // The profile, stock, terminal, supervisor and pool binds must work even without
    // the UI running. Port zero is already attached by the real ipc.start above.
    let inputs = Desktop {
        binary,
        cwd: profile.path().to_owned(),
        user_data: user_data.clone(),
        private,
        bridge: profile.path().join("gui-bridge"),
        argv: vec![profile.path().to_string_lossy().into_owned()],
        locale: "en".into(),
    };
    let plan = bind(&inputs, false).expect("the core owns the native desktop");
    assert_eq!(plan["windows"], json!([{"cwd":profile.path()}]));
    assert_eq!(
        call("pool.windowCwds", json!({"windows":[19]})).unwrap(),
        json!([null])
    );
    assert!(
        call(
            "desktop.quitCheck",
            json!({"file":user_data.join("prefs.json")})
        )
        .unwrap()["confirm"]
            .is_null()
    );

    let check_services = |plan: &Value, pid: u32| {
        assert!(plan["services"]["devices"].is_u64(), "{plan}");
        assert_eq!(plan["services"]["memsync"], true, "{plan}");
        assert_eq!(plan["services"]["schedules"], 0, "{plan}");
        // Invoke the real page entry points. These also check the profile bindings
        // and the owners that the background jobs consult on reconnect.
        for channel in [
            "remote:get-state",
            "mobile-web:get-state",
            "mobile-web:devices-list",
            "ai-memory:get-state",
            "disk-care:get-state",
            "setup:get-state",
            "cli-tools:get-state",
            "updater:getStatus",
            "schedules:command",
            "diagnostics:build",
        ] {
            let args = if channel == "schedules:command" {
                json!([{"action":"get"}])
            } else {
                json!([])
            };
            let result = core_ipc::start_call(&caller(), Dir::Invoke, channel, &args)
                .unwrap_or_else(|e| panic!("{channel}: {e:?}"))
                .blocking_wait_for(BOOT)
                .unwrap_or_else(|e| panic!("{channel}: {e:?}"))
                .unwrap();
            if channel == "diagnostics:build" {
                let text = result.as_str().unwrap();
                assert!(text.contains("token=<secret>"));
                assert!(!text.contains("private-marker"));
                continue;
            }
            assert!(
                result.is_object() || result.is_array(),
                "{channel}: {result}"
            );
        }
        let running = tree(pid);
        assert!(
            running.iter().any(|(running, _)| *running == pid),
            "the core runs"
        );
        let node: Vec<_> = running
            .iter()
            .filter(|(_, program)| is_node(program))
            .collect();
        assert!(node.is_empty(), "Node in the core's tree: {node:?}");
    };
    check_services(&plan, pid);

    // Drop the first generation with all clocks still running. A fresh process
    // must rebuild the same service owners without a hosted ready listener.
    let (answer, stopped) = mpsc::channel();
    assert!(owner().handle(
        "core.stop",
        &json!({"generation":generation}),
        Box::new(move |result| {
            let _ = answer.send(result);
        })
    ));
    stopped.recv_timeout(BOOT).unwrap().unwrap();
    until("the old core's exit", || !alive(pid));
    until("the old connection's end", || {
        own_restarts().current.is_none()
    });
    let (answer, started) = mpsc::channel();
    let replacement = start_own(
        &inputs.binary,
        &inputs.cwd,
        &inputs.user_data,
        inputs.private.as_ref(),
        Box::new(move |result| {
            let _ = answer.send(result);
        }),
    )
    .unwrap();
    assert_ne!(replacement, generation);
    let pid = u32::try_from(
        started.recv_timeout(BOOT).unwrap().unwrap()["pid"]
            .as_u64()
            .unwrap(),
    )
    .unwrap();
    let recovered = bind(&inputs, true).expect("bind after a lost core");
    check_services(&recovered, pid);

    // Verify the real stop receipts too. The shell's ordinary quit drives these same stages.
    for method in [
        "desktop.finalize",
        "terminal.saveForQuit",
        "desktop.teardown",
        "desktop.settle",
    ] {
        call(method, json!({})).unwrap_or_else(|error| panic!("{method} failed: {error:?}"));
    }

    // The quit's last step: no core, no endpoint folder, no running generation.
    end_all();
    until("the core's end", || !alive(pid));
    until("the clients endpoint folder's removal", || {
        folder.as_ref().is_none_or(|folder| !folder.exists())
            && OWN_PLACES.lock().unwrap().as_ref().is_none_or(|places| {
                !places.contains_key(&generation) && !places.contains_key(&replacement)
            })
    });
    until("core_ipc's end of the generation", || {
        core_ipc::start_call(&caller(), Dir::Invoke, "prefs:get", &json!([{}])).is_err()
    });
    assert_eq!(own_restarts().current, None);
}

/// A real desktop run, isolated from the test process's singletons and from the user's
/// profile. No main bundle or Node executable is staged. macOS drives the ordinary signal
/// quit path and an actual WKWebView. The cross-platform process test above needs only core.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a built momo-core and momo-tauri-shell, and a logged-in macOS desktop"]
fn native_core_boot_loads_windows_recovers_their_projects_and_quits() {
    use std::fs;
    use std::process::{Child, Stdio};

    struct DesktopChild(Child);
    impl Drop for DesktopChild {
        fn drop(&mut self) {
            if self.0.try_wait().is_ok_and(|status| status.is_none()) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    let app = tempfile::tempdir().unwrap();
    let root = app.path().canonicalize().unwrap();
    let profile = root.join("userData");
    let projects = [root.join("first"), root.join("second")];
    for dir in [
        "userData",
        "first",
        "second",
        "out/preload",
        "out/renderer",
        "resources/gui-bridge",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let core = core_binary(&root.join("resources"), false);
    fs::create_dir_all(core.parent().unwrap()).unwrap();
    let binary = momo_core().canonicalize().unwrap();
    std::os::unix::fs::symlink(binary, &core).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"momo","version":"0.0.0-test"}"#,
    )
    .unwrap();
    // This fixture has no renderer preload to acknowledge a migration. Complete only
    // its empty profile so the first page the test observes is the app document.
    let mut migration = crate::profile::Profile::open(&profile).unwrap();
    let offer = migration.offer().unwrap();
    assert!(offer["items"].as_object().unwrap().is_empty());
    migration
        .acknowledge(offer["id"].as_str().unwrap(), 0)
        .unwrap();
    fs::write(root.join("out/preload/tauri.js"), "void 0;").unwrap();
    fs::write(
        root.join("out/renderer/index.html"),
        "<!doctype html><title>Momo</title><main>Ready</main>",
    )
    .unwrap();
    let shell = std::env::var_os("MOMO_SHELL_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            // Cargo puts harnesses in <profile>/deps or <profile>/build/<crate>/<hash>/out.
            std::env::current_exe()
                .unwrap()
                .ancestors()
                .find(|dir| dir.ends_with("deps") || dir.ends_with("build"))
                .and_then(Path::parent)
                .expect("set MOMO_SHELL_BIN for a harness outside Cargo's target directory")
                .join("momo-tauri-shell")
        })
        .canonicalize()
        .expect("build momo-tauri-shell before this test");
    let mut launch = Command::new(shell);
    launch
        .current_dir(&root)
        .env("MOMO_APP_DIR", &root)
        .env("MOMO_TEST_MOMO_HOME", &root)
        .env("MOMO_TEST_USER_DATA_DIR", &profile)
        .env("MOMO_HEADLESS", "1")
        .env_remove("MOMO_APP_ENTRY")
        .env_remove("ELECTRON_RENDERER_URL")
        .env_remove("MOMO_TEST_SHELL_FAIL_START")
        .env_remove("MOMO_LAUNCH_GUARD")
        .stdin(Stdio::null());
    let mut child = DesktopChild(launch.arg(&projects[0]).spawn().unwrap());
    let shell_pid = child.0.id();
    let log = profile.join("tauri-shell.jsonl");
    let events = || {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect::<Vec<_>>()
    };
    let event = |name: &str| events().into_iter().rev().find(|row| row["event"] == name);
    let saved = || {
        let content = fs::read(profile.join("prefs.json")).unwrap_or_default();
        let prefs = serde_json::from_slice::<Value>(&content).unwrap_or_default();
        prefs["tabLayouts"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|window| {
                window["tabs"][0]["cwd"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect::<Vec<_>>()
    };
    let signal = |pid: u32, kind: &str| {
        assert!(
            Command::new("kill")
                .arg(kind)
                .arg(pid.to_string())
                .status()
                .unwrap()
                .success()
        );
    };
    until("a mounted native app window", || {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "startup failed: {:?}",
            events()
        );
        event("desktop.ready").is_some() && event("desktop.page_loaded").is_some()
    });
    let ready = event("desktop.ready").unwrap();
    assert_eq!(ready["windows"], 1);
    let first = ready["pid"].as_u64().unwrap() as u32;
    let running = tree(shell_pid);
    assert!(running.iter().any(|(pid, _)| *pid == first));
    assert!(running.iter().all(|(_, program)| !is_node(program)));

    // Hand over another project through the actual instance listener.
    let mut second = Command::new(launch.get_program());
    second.envs(
        launch
            .get_envs()
            .filter_map(|(k, v)| v.map(|value| (k, value))),
    );
    assert!(
        second
            .current_dir(&root)
            .arg(&projects[1])
            .status()
            .unwrap()
            .success()
    );
    let expected = projects
        .map(|path| path.to_string_lossy().into_owned())
        .to_vec();
    until("both projects' tabs", || {
        saved() == expected
            && events()
                .iter()
                .filter(|e| e["event"] == "desktop.page_loaded")
                .count()
                == 2
    });
    assert!(event("profile.migrate.gave_up").is_none());
    signal(first, "-KILL");
    until("a new bound pool", || {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "shell ended during recovery"
        );
        assert!(
            event("desktop.reconnect_failed").is_none(),
            "{:?}",
            events()
        );
        event("desktop.reconnected").is_some()
    });
    let next = event("desktop.reconnected").unwrap();
    assert_eq!(next["windows"], 2);
    assert_ne!(next["generation"], ready["generation"]);
    let successor = next["pid"].as_u64().unwrap() as u32;
    assert_ne!(successor, first);
    assert!(!alive(first));
    let running = tree(shell_pid);
    assert!(running.iter().any(|(pid, _)| *pid == successor));
    assert!(running.iter().all(|(_, program)| !is_node(program)));
    assert_eq!(saved(), expected);
    signal(shell_pid, "-TERM");
    until("the shell's quit chain", || {
        child.0.try_wait().unwrap().is_some()
    });
    assert!(child.0.wait().unwrap().success(), "{:?}", events());
    assert!(event("quit.core_failed").is_none());
    assert!(event("window.children.close_failed").is_none());
    assert_eq!(event("exit").unwrap()["code"], 0);
    assert!(!alive(successor));
    assert_eq!(saved(), expected);
}
