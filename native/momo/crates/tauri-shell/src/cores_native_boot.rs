//! B4's (#361) Node-free core boot, before `node_host` is deleted: the real `momo-core` started by `cores::start_own`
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

    // Launch order without Node: the shell's own policy and `<userData>` first, then the core.
    ipc_router::route_core(&user_data);
    let (answer, answered_start) = mpsc::channel();
    let generation = start_own(
        &binary,
        profile.path(),
        &user_data,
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
    assert_eq!(pending.wait_for(BOOT), Ok(Some(json!("no-node"))));
    // `ipc.start` answered: the restart rule counts this start as a good one.
    assert_eq!(own_restarts().current, Some((generation, true)));
    assert_eq!(own_restarts().failed, 0);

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

    // The quit's last step: no core, no endpoint folder, no running generation.
    end_all();
    until("the core's end", || !alive(pid));
    until("the clients endpoint folder's removal", || {
        folder.as_ref().is_none_or(|folder| !folder.exists())
            && OWN_PLACES
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|places| !places.contains_key(&generation))
    });
    until("core_ipc's end of the generation", || {
        core_ipc::start_call(&caller(), Dir::Invoke, "prefs:get", &json!([{}])).is_err()
    });
    assert_eq!(own_restarts().current, None);
}
