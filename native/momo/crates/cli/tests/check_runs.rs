//! `momo check` end to end through the built binary, with plain shell commands: a disk stop is never a pass, a
//! running check is followed only by a request it answers, and a cancelled waiter never starts.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

struct Case {
    dir: PathBuf,
}

impl Case {
    fn new(name: &str) -> Case {
        let dir =
            std::env::temp_dir().join(format!("momo-check-runs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work")).unwrap();
        std::fs::write(dir.join("work").join("input.txt"), "one").unwrap();
        Case { dir }
    }

    fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_momo"));
        c.args(args)
            .current_dir(self.work())
            .env("MOMO_HEAVY_DIR", self.dir.join("heavy"))
            .env("MOMO_CHECKS_DIR", self.dir.join("store"))
            .env("MOMO_HEAVY_SLOTS", "1")
            .env_remove("MOMO_CHECK_BLOCKING")
            .env_remove("MOMO_WRITE_BYTES")
            .env_remove("MOMO_HEAVY_HELD")
            .env_remove("MOMO_CHECK_RUN");
        for (k, v) in env {
            c.env(k, v);
        }
        c
    }

    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> (Output, String) {
        let out = self.command(args, env).output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out, text)
    }

    fn spawn(&self, args: &[&str]) -> Child {
        self.command(args, &[])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn hold_only_slot(&self) -> Child {
        let mut hold = self
            .command(&["heavy", "hold"], &[])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(hold.stdout.as_mut().unwrap()),
            &mut line,
        )
        .unwrap();
        assert!(line.starts_with("held"), "{line}");
        hold
    }

    /// The newest run's journal.
    fn latest(&self) -> Option<serde_json::Value> {
        let mut runs: Vec<PathBuf> = std::fs::read_dir(self.dir.join("store").join("runs"))
            .ok()?
            .flatten()
            .map(|e| e.path())
            .collect();
        runs.sort();
        let text = std::fs::read_to_string(runs.last()?.join("run.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn wait_for(&self, what: &str, cond: impl Fn(&Case) -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        while !cond(self) {
            assert!(Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn state(run: &Option<serde_json::Value>) -> String {
    run.as_ref()
        .and_then(|r| r["state"].as_str())
        .unwrap_or("")
        .to_string()
}

#[test]
fn a_command_stopped_for_disk_space_is_never_a_pass_or_reused() {
    let case = Case::new("disk");
    // Exits 0 on SIGTERM, as many test runners do.
    let cmd = [
        "check",
        "--light",
        "--",
        "sh",
        "-c",
        "trap 'exit 0' TERM; sleep 60 & wait",
    ];
    // The watch reads the disk every 400 ms instead of every 5 s: the stop is the same, sooner.
    let low = [
        ("MOMO_HEAVY_MIN_FREE_GB", "0"),
        ("MOMO_HEAVY_DANGER_GB", "1000000"),
        ("MOMO_HEAVY_WATCH_MS", "400"),
    ];
    let (out, text) = case.run(&cmd, &low);
    assert_ne!(out.status.code(), Some(0), "{text}");
    assert!(text.contains("stopping the command"), "{text}");
    assert_eq!(state(&case.latest()), "error", "{text}");
    let (_, again) = case.run(
        &[
            "check",
            "--light",
            "--",
            "sh",
            "-c",
            "trap 'exit 0' TERM; sleep 60 & wait",
        ],
        &low,
    );
    assert!(
        again.contains("no earlier run"),
        "the stopped run was reused: {again}"
    );
}

#[test]
fn a_running_check_is_followed_only_on_the_same_inputs_and_mode() {
    let case = Case::new("attach");
    let cmd = ["check", "--light", "--", "sh", "-c", "sleep 30"];
    let mut follower = case.spawn(&cmd);
    case.wait_for("the first run to read its inputs", |c| {
        c.latest()
            .is_some_and(|r| r["state"] == "running" && !r["inputs"].is_null())
    });
    let first = case.latest().unwrap()["id"].as_str().unwrap().to_string();
    // What another request decides is its first line; then it is let go (the run it starts goes on its own).
    let first_line = |args: &[&str]| {
        let mut child = case.spawn(args);
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stderr.as_mut().unwrap()),
            &mut line,
        )
        .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        line
    };
    let same = first_line(&cmd);
    assert!(
        same.contains("already under way on the same inputs") && same.contains(&first),
        "{same}"
    );
    let release = first_line(&[
        "check",
        "--light",
        "--release",
        "--",
        "sh",
        "-c",
        "sleep 30",
    ]);
    assert!(release.contains("not the same kind of run"), "{release}");
    std::fs::write(case.work().join("input.txt"), "two").unwrap();
    let edited = first_line(&cmd);
    assert!(
        edited.contains("on other inputs"),
        "an edited tree followed an older run: {edited}"
    );
    for run in std::fs::read_dir(case.dir.join("store").join("runs"))
        .unwrap()
        .flatten()
    {
        let id = run.file_name().to_string_lossy().into_owned();
        let _ = case.run(&["check", "cancel", &id], &[]);
    }
    let _ = follower.wait();
}

#[test]
fn blocking_check_passes_a_normal_once_without_changing_the_release_verdict() {
    let case = Case::new("blocking");
    let mut holder = case.hold_only_slot();
    let mut children = Vec::new();
    for name in ["normal", "first", "second"] {
        let mut cmd = case.command(
            &[
                "check",
                "--",
                "sh",
                "-c",
                &format!("echo {name} >> ../order"),
            ],
            &[],
        );
        if name != "normal" {
            cmd.env("MOMO_CHECK_BLOCKING", "1");
        }
        children.push(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        case.wait_for("every check to be waiting", |c| {
            let (out, text) = c.run(&["checks", "status"], &[]);
            assert!(out.status.success(), "{text}");
            let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            data["runs"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["state"] == "waiting" && r["lane"] == "local")
                .count()
                == children.len()
        });
    }
    assert!(!case.dir.join("order").exists());
    drop(holder.stdin.take());
    assert!(holder.wait().unwrap().success());
    for child in children {
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
    }
    assert_eq!(
        std::fs::read_to_string(case.dir.join("order")).unwrap(),
        "first\nnormal\nsecond\n"
    );
}

#[test]
fn queued_check_reuses_a_pass_that_arrived_while_it_waited() {
    let case = Case::new("waiting-pass");
    let mut hold = case.hold_only_slot();
    let script = "echo run >> ../attempts";
    let waiting = case.spawn(&["check", "--", "sh", "-c", script]);
    case.wait_for("the queued check", |c| state(&c.latest()) == "waiting");
    let (out, log) = case.run(
        &["check", "--full", "--light", "--", "sh", "-c", script],
        &[],
    );
    drop(hold.stdin.take());
    assert!(hold.wait().unwrap().success());
    let result = waiting.wait_with_output().unwrap();
    assert!(out.status.success(), "{log}");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        std::fs::read_to_string(case.dir.join("attempts")).unwrap(),
        "run\n"
    );
}

#[test]
fn a_first_cargo_check_without_a_write_estimate_waits_then_runs() {
    let case = Case::new("cargo-wait");
    std::fs::write(
        case.work().join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\nedition='2024'\n[lib]\npath='probe.rs'\n",
    )
    .unwrap();
    std::fs::write(
        case.work().join("probe.rs"),
        "#[test] fn runs() { std::fs::write(\"../ran\", \"yes\").unwrap(); }",
    )
    .unwrap();
    let cargo = env!("CARGO");
    assert!(
        Command::new(cargo)
            .args(["generate-lockfile", "--offline"])
            .current_dir(case.work())
            .status()
            .unwrap()
            .success()
    );
    let mut hold = case.hold_only_slot();
    let check = case
        .command(&["check", "--", cargo, "test", "--offline", "--lib"], &[])
        .env("CARGO_TARGET_DIR", case.dir.join("target"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    case.wait_for("the first cargo test to queue", |c| {
        state(&c.latest()) == "waiting"
    });
    assert!(!case.dir.join("ran").exists());
    drop(hold.stdin.take());
    assert!(hold.wait().unwrap().success());
    let result = check.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(std::fs::read(case.dir.join("ran")).unwrap(), b"yes");
}

#[test]
fn an_undeclared_shell_run_waits_behind_the_holder_then_runs() {
    let case = Case::new("shell-wait");
    let mut hold = case.hold_only_slot();
    let run = case.spawn(&["run", "--heavy", "--", "sh", "-c", "echo yes > ../ran"]);
    case.wait_for("the shell command to queue", |c| {
        std::fs::read_dir(c.dir.join("heavy/queue"))
            .is_ok_and(|mut entries| entries.next().is_some())
    });
    assert!(!case.dir.join("ran").exists());
    drop(hold.stdin.take());
    assert!(hold.wait().unwrap().success());
    let result = run.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(std::fs::read(case.dir.join("ran")).unwrap(), b"yes\n");
}

#[test]
fn a_cancelled_waiter_never_runs_its_command() {
    let case = Case::new("cancel");
    // Hold the only slot.
    let mut hold = case
        .command(&["heavy", "hold"], &[])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(hold.stdout.as_mut().unwrap()),
        &mut line,
    )
    .unwrap();
    assert!(line.starts_with("held"), "{line}");
    let marker: &Path = &case.dir.join("ran");
    let script = format!("touch '{}'", marker.display());
    let waiter = case.spawn(&["check", "--", "sh", "-c", &script]);
    case.wait_for("the check to wait", |c| state(&c.latest()) == "waiting");
    let id = case.latest().unwrap()["id"].as_str().unwrap().to_string();
    let (out, text) = case.run(&["check", "cancel", &id], &[]);
    assert!(out.status.success(), "{text}");
    case.wait_for("the waiter to give up", |c| {
        state(&c.latest()) == "cancelled"
    });
    drop(hold.stdin.take());
    let _ = hold.wait();
    let _ = waiter.wait_with_output();
    std::thread::sleep(Duration::from_millis(500));
    assert!(!marker.exists(), "the cancelled check ran its command");
}

#[test]
fn a_session_cancels_only_a_run_it_started() {
    let case = Case::new("cancel-owner");
    let mut check = case
        .command(
            &["check", "--", "sleep", "30"],
            &[("MOMO_SESSION_TAG", "tab-a")],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    case.wait_for("the check to run", |c| state(&c.latest()) == "running");
    let id = case.latest().unwrap()["id"].as_str().unwrap().to_string();

    let (out, text) = case.run(&["check", "cancel", &id], &[("MOMO_SESSION_TAG", "tab-b")]);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(text.contains("another session (tab-a)"), "{text}");
    assert_eq!(state(&case.latest()), "running");

    // `checks wait` ends with the run and answers that there is no judgment.
    let waiter = case.spawn(&["checks", "wait", &id]);
    let (out, text) = case.run(&["check", "cancel", &id], &[("MOMO_SESSION_TAG", "tab-a")]);
    assert!(out.status.success(), "{text}");
    let waited = waiter.wait_with_output().unwrap();
    assert_eq!(waited.status.code(), Some(4));
    let answer: serde_json::Value = serde_json::from_slice(&waited.stdout).unwrap();
    assert_eq!(answer["verdict"], "unknown");
    assert_eq!(answer["next"], "rerun-failed");
    let _ = check.wait();
}
