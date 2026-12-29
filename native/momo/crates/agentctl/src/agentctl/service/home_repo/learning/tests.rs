use super::*;
use serde_json::json;

const CLAUDE: BackendId = BackendId::ProviderCli(Cli::ClaudeCode);
const FAILED: &str = "error[E0308]: private-keyword in /private/workspace";
const PASSED: &str = "test result: ok. 18 passed; 0 failed; 0 ignored";
const RUN: &str = "cargo test -p private-package";

fn start(tracker: &mut Tracker, id: &str, name: &str, args: Value) {
    tracker.observe(
        CLAUDE,
        &json!({
            "type":"tool_execution_start", "toolCallId":id, "toolName":name, "args":args
        }),
        Path::new("/private/workspace"),
    );
}

fn end(tracker: &mut Tracker, id: &str, name: &str, failed: bool, text: &str) {
    tracker.observe(
        CLAUDE,
        &json!({
            "type":"tool_execution_end", "toolCallId":id, "toolName":name, "isError":failed,
            "result":{"content":[{"type":"text","text":text}]}
        }),
        Path::new("/private/workspace"),
    );
}

fn run(tracker: &mut Tracker, id: &str, command: &str, failed: bool, text: &str) {
    start(tracker, id, "Bash", json!({"command":command}));
    end(tracker, id, "Bash", failed, text);
}

fn edit(tracker: &mut Tracker, id: &str) {
    start(
        tracker,
        id,
        "Edit",
        json!({"file_path":"src/parser.rs","new_string":"secret body"}),
    );
    end(tracker, id, "Edit", false, "private edit response");
}

#[test]
fn only_the_matching_post_edit_run_proves_a_recovery() {
    let mut tracker = Tracker::default();
    run(&mut tracker, "a", RUN, true, FAILED);
    edit(&mut tracker, "b");
    run(&mut tracker, "c", "cargo test -p other", false, PASSED);
    assert!(tracker.proposals(false).is_empty());
    assert!(tracker.proposals(true).is_empty());
    run(&mut tracker, "d", RUN, false, PASSED);
    assert_eq!(tracker.outcomes(), [false, true, true]);
    run(&mut tracker, "d2", RUN, false, PASSED);
    let proposals = tracker.proposals(false);
    assert_eq!(proposals.len(), 1);
    let proposal = &proposals[0].1;
    assert_eq!(proposal.kind, Kind::Lesson);
    assert_eq!(proposal.applies_to, ["file:src/parser.rs"]);
    assert!(proposal.title.contains("cargo test E0308"));
    let serialized = serde_json::to_string(proposal).unwrap();
    for raw in ["private", "secret body", PASSED, RUN] {
        assert!(!serialized.contains(raw));
    }
    run(&mut tracker, "e", RUN, true, FAILED);
    assert!(tracker.proposals(false).is_empty());
    edit(&mut tracker, "f");
    run(&mut tracker, "g", RUN, false, PASSED);
    assert_eq!(tracker.proposals(false).len(), 1);
    run(&mut tracker, "h", RUN, true, &"x".repeat(256 * 1024 + 1));
    assert!(tracker.proposals(false).is_empty());
}

#[test]
fn a_correction_needs_a_successful_source_edit_and_checked_result() {
    let mut tracker = Tracker::default();
    run(&mut tracker, "a", RUN, false, PASSED);
    assert!(tracker.proposals(true).is_empty());
    edit(&mut tracker, "b");
    assert!(tracker.proposals(true).is_empty());
    run(&mut tracker, "c", RUN, false, PASSED);
    assert!(tracker.proposals(false).is_empty());
    assert_eq!(tracker.proposals(true)[0].1.kind, Kind::Correction);
    edit(&mut tracker, "d");
    assert!(tracker.proposals(true).is_empty());
}

#[test]
fn another_failed_check_blocks_correction_even_without_a_tool_error() {
    for (details, output, diagnosed) in [
        (json!({}), "1 passed\nExit code: 1", false),
        (json!({}), FAILED, false),
        (json!({"exitCode":1}), PASSED, false),
        (json!({"exitCode":1}), "0 failed\n10 failed", true),
        (json!({"exitCode":1}), FAILED, true),
    ] {
        let mut tracker = Tracker::default();
        edit(&mut tracker, "edit");
        run(&mut tracker, "a", "cargo test -p other", false, PASSED);
        assert_eq!(tracker.proposals(true).len(), 1);
        start(&mut tracker, "b", "Bash", json!({"command":RUN}));
        tracker.observe(
            CLAUDE,
            &json!({
                "type":"tool_execution_end","toolCallId":"b","toolName":"Bash","isError":false,
                "result":{"content":[{"type":"text","text":output}],"details":details}
            }),
            Path::new("/private/workspace"),
        );
        assert!(tracker.proposals(true).is_empty(), "{details} {output}");
        let expected: &[bool] = if diagnosed { &[true, false] } else { &[true] };
        assert_eq!(tracker.outcomes(), expected);
        edit(&mut tracker, "fix");
        run(&mut tracker, "retry", RUN, false, PASSED);
        assert_eq!(!tracker.proposals(false).is_empty(), diagnosed);
    }
}

#[test]
fn empty_contradictory_stale_or_unverified_results_never_publish() {
    let mut tracker = Tracker::default();
    run(&mut tracker, "a", RUN, true, FAILED);
    assert!(tracker.proposals(false).is_empty());
    start(&mut tracker, "b", "Bash", json!({"command":RUN}));
    edit(&mut tracker, "c");
    end(&mut tracker, "b", "Bash", false, PASSED);
    end(&mut tracker, "unknown", "Bash", false, PASSED);
    for (id, output) in [
        "",
        "ok",
        "0 passed",
        "10 passwords found",
        "10 passed, 1 failed",
        "10 passed, 1 error",
        "10 passed\nFAIL src/main.test.ts",
        "10 passed\n\x1b[31mFAIL\x1b[0m src/main.test.ts",
        "FAILED test_parser.py::test_types\n10 passed",
        "10 passed\nTraceback (most recent call last):",
        "ok  project/parser\nFAIL\n1 passed",
        "1 passed\n--- FAIL: TestParser",
        "test parser ... FAILED\n2 passed",
        "exit_code: 1\n3 passed",
        "cancelled 1 passed",
        "test lane::cancelled_prompt ... ok\n1 passed\nrun canceled",
        "test error::cleanup ... ok\n1 passed\nerror: failed to run doctests",
        "test error: interrupted ... ok\n1 passed",
        "test cancelled_job ... ok",
    ]
    .into_iter()
    .enumerate()
    {
        run(&mut tracker, &id.to_string(), RUN, false, output);
    }
    assert_eq!(tracker.outcomes(), [false]);
    assert!(tracker.proposals(false).is_empty());
    assert!(tracker.proposals(true).is_empty());
    let mut no_edit = Tracker::default();
    run(&mut no_edit, "a", RUN, true, FAILED);
    run(&mut no_edit, "b", RUN, false, PASSED);
    assert!(no_edit.proposals(false).is_empty());
}

#[test]
fn lookup_shell_escape_external_tool_and_unsafe_file_are_not_proof() {
    let cwd = Path::new("/private/workspace");
    for command in [
        "echo cargo test",
        "cargo test || true",
        "cargo test --help",
        "cargo test -- --list",
        "vitest run --list=true",
        "pytest --collect-only",
        "cargo test --no-run",
        "cargo test --manifest-path=../other/Cargo.toml",
        "cargo test && echo done",
        "cargo test; true",
        "cargo test | cat",
        "cargo test\ntrue",
    ] {
        assert!(check::parse(&json!({"command":command}), cwd).is_none());
    }
    assert!(check::parse(&json!({"command":RUN,"cwd":"../other"}), cwd).is_none());
    assert!(
        check::parse(
            &json!({"command":"/bin/zsh -lc 'cargo test --locked'"}),
            cwd
        )
        .is_some()
    );
    for name in ["mcp__external__Bash", "shell", "run_command"] {
        assert!(action(CLAUDE, name, &json!({"command":RUN}), cwd, 0).is_none());
    }
    for path in [
        "../private.rs",
        ".env",
        "src/.secrets.rs",
        "src/../../x.rs",
        "src/[[fragment]].rs",
        "C:\\outside\\secret.rs",
    ] {
        assert!(source_file(path, cwd).is_none(), "{path}");
    }
}

#[test]
fn each_backend_tracks_native_edits_and_foreground_check_chains() {
    use crate::agent::DirectApiProvider;
    let command = "cd app && momo check -- cargo test --locked && cargo check";
    for (backend, shell, args, edit, file, target) in [
        (
            CLAUDE,
            "Bash",
            json!({"command":command}),
            "Write",
            json!({"file_path":"README.md"}),
            "README.md",
        ),
        (
            BackendId::ProviderCli(Cli::Codex),
            "shell",
            json!({"command":["/bin/zsh","-lc",command]}),
            "apply_patch",
            json!({"changes":[{"path":"config/Cargo.toml"}]}),
            "config/Cargo.toml",
        ),
        (
            BackendId::ProviderCli(Cli::Antigravity),
            "run_command",
            json!({"CommandLine":command,"WaitMsBeforeAsync":500,"Cwd":"."}),
            "replace_file_content",
            json!({"TargetFile":"src/build.yaml"}),
            "src/build.yaml",
        ),
        (
            BackendId::DirectApi(DirectApiProvider::OpenAi),
            "run_command",
            json!({"command":command}),
            "apply_patch",
            json!({"path":"package.json"}),
            "package.json",
        ),
        (
            BackendId::Omp,
            "bash",
            json!({"command":command}),
            "edit",
            json!({"path":"tools/setup.sh"}),
            "tools/setup.sh",
        ),
    ] {
        let mut tracker = Tracker::default();
        let cwd = Path::new("/private/workspace");
        for (id, name, args, failed, output) in [
            ("failed", shell, args.clone(), true, FAILED),
            ("edit", edit, file, false, "file changed"),
            (
                "passed",
                shell,
                args,
                false,
                "Finished check\ntest result: ok. 2 passed; 0 failed",
            ),
        ] {
            tracker.observe(
                backend,
                &json!({
                    "type":"tool_execution_start","toolCallId":id,"toolName":name,"args":args
                }),
                cwd,
            );
            tracker.observe(backend, &json!({
                "type":"tool_execution_end","toolCallId":id,"toolName":name,"isError":failed,
                "result":{"content":[{"type":"text","text":output}],"details":{"exitCode":i32::from(failed)}}
            }), cwd);
        }
        let proposals = tracker.proposals(false);
        assert_eq!(proposals.len(), 1, "{backend:?}");
        assert_eq!(proposals[0].1.applies_to, [format!("file:{target}")]);
        assert_eq!(proposals[0].0, "passed");
    }
}

#[test]
fn stock_edits_use_only_successful_local_file_results_when_no_path_was_given() {
    let cwd = std::env::current_dir().unwrap();
    let edited = |name: &str, args: Value, details: Value, failed: bool| {
        let mut tracker = Tracker::default();
        for frame in [
            json!({"type":"tool_execution_start","toolCallId":"edit","toolName":name,"args":args}),
            json!({"type":"tool_execution_end","toolCallId":"edit","toolName":name,"isError":failed,
                "result":{"details":details}}),
        ] {
            tracker.observe(BackendId::Omp, &frame, &cwd);
        }
        tracker.file
    };
    let patch = json!({"input":"opaque edit body"});
    let changed = json!({"path":cwd.join("src/lib.rs"),"op":"update"});
    let files = json!({"perFileResults":[
        {"path":"src/unmodified.rs","isError":true},
        {"path":"src/old.rs","move":"src/renamed.rs"},
    ]});
    assert_eq!(
        edited("edit", patch.clone(), files, false).as_deref(),
        Some("src/renamed.rs")
    );
    assert_eq!(
        edited("edit", patch.clone(), changed.clone(), false).as_deref(),
        Some("src/lib.rs")
    );
    assert!(edited("edit", patch.clone(), changed.clone(), true).is_none());
    for invalid in [
        json!({"path":"../outside.rs"}),
        json!({"path":"credentials.json"}),
        json!({"path":"xd://momo_report"}),
        json!({"server":"other"}),
    ] {
        assert!(edited("edit", invalid, changed.clone(), false).is_none());
    }
    for invalid in [
        json!({"path":"/other/project.rs"}),
        json!({"path":"secrets.toml"}),
        json!({"perFileResults":[{"path":"src/foo.rs","isError":true}]}),
        json!({"perFileResults":[{"path":"src/foo.rs","move":"../foo.rs"}]}),
        json!({"async":{"jobId":"a"},"path":"src/lib.rs"}),
    ] {
        assert!(edited("edit", patch.clone(), invalid, false).is_none());
    }
}

#[test]
fn the_complete_chain_must_be_rerun_after_the_edit() {
    let mut tracker = Tracker::default();
    let chain = "cargo fmt --all --check && momo check --full -- cargo test";
    run(&mut tracker, "initial", chain, true, FAILED);
    edit(&mut tracker, "edit");
    run(
        &mut tracker,
        "part",
        "momo check --full -- cargo test",
        false,
        PASSED,
    );
    assert!(tracker.proposals(false).is_empty());
    run(&mut tracker, "full", chain, false, PASSED);
    assert_eq!(tracker.proposals(false).len(), 1);
}

#[test]
fn a_mismatched_end_cannot_release_the_guard_on_an_unfinished_rerun() {
    let mut tracker = Tracker::default();
    run(&mut tracker, "failure", RUN, true, FAILED);
    edit(&mut tracker, "edit");
    run(&mut tracker, "pass", RUN, false, PASSED);
    assert_eq!(tracker.proposals(false).len(), 1);
    start(&mut tracker, "rerun", "Bash", json!({"command":RUN}));
    end(&mut tracker, "rerun", "shell", false, PASSED);
    assert!(tracker.proposals(false).is_empty());
    tracker.observe(
        CLAUDE,
        &json!({"type":"tool_execution_end","toolCallId":"rerun","toolName":"Bash"}),
        Path::new("/private/workspace"),
    );
    assert!(tracker.proposals(false).is_empty());
    end(&mut tracker, "rerun", "Bash", true, FAILED);
    assert!(tracker.proposals(false).is_empty());
    assert_eq!(tracker.outcomes(), [false, true, false]);
}

#[test]
fn an_async_acknowledgement_cannot_establish_a_failure_or_a_repair() {
    for (details, output) in [
        (json!({"async":{"jobId":"pending"}}), FAILED.to_owned()),
        (json!({}), format!("{FAILED}\n[backgrounded as pending]")),
    ] {
        let mut tracker = Tracker::default();
        start(&mut tracker, "job", "Bash", json!({"command":RUN}));
        tracker.observe(
            CLAUDE,
            &json!({
                "type":"tool_execution_end","toolCallId":"job","toolName":"Bash","isError":true,
                "result":{"content":[{"type":"text","text":output}],"details":details}
            }),
            Path::new("/private/workspace"),
        );
        edit(&mut tracker, "edit");
        run(&mut tracker, "pass", RUN, false, PASSED);
        assert!(tracker.proposals(false).is_empty());
        assert_eq!(tracker.outcomes(), [true]);
    }
}

#[test]
fn background_and_incomplete_results_cannot_verify_an_edit() {
    let mut tracker = Tracker::default();
    edit(&mut tracker, "a");
    for (details, text) in [
        (json!({"async":{"jobId":"a"}}), PASSED),
        (json!({"timedOut":true}), PASSED),
        (json!({"exitCode":1}), PASSED),
        (json!({}), "1 passed\n[backgrounded as job-12]"),
        (
            json!({}),
            "1 passed\nCommand ID: xyz\nThe command is still running in the background",
        ),
        (json!({}), "1 passed\n[Command aborted]"),
        (json!({}), "1 passed\nProcess exited with code 1"),
        (json!({}), "1 passed\nExit code: 1"),
        (json!({}), "1 passed\n2 tests failed"),
        (json!({}), "1 passed\n1 quarantined failed"),
    ] {
        start(&mut tracker, "run", "Bash", json!({"command":RUN}));
        tracker.observe(
            CLAUDE,
            &json!({
                "type":"tool_execution_end","toolCallId":"run","toolName":"Bash","isError":false,
                "result":{"content":[{"type":"text","text":text}],"details":details}
            }),
            Path::new("/private/workspace"),
        );
        assert!(tracker.proposals(true).is_empty(), "{details:?} {text}");
    }
    start(&mut tracker, "split", "Bash", json!({"command":RUN}));
    tracker.observe(
        CLAUDE,
        &json!({
            "type":"tool_execution_end","toolCallId":"split","toolName":"Bash","isError":false,
            "result":{"content":[
                {"type":"text","text":PASSED},
                {"type":"text","text":"1 failed"}
            ]}
        }),
        Path::new("/private/workspace"),
    );
    assert!(tracker.outcomes().is_empty());
    assert!(tracker.proposals(true).is_empty());
}

#[test]
fn official_cli_wrappers_always_require_a_native_runner_receipt() {
    use momo_checks::check::SessionCommand;

    let root = Path::new("/private/workspace");
    for command in [
        r#""${MOMO_CLI_COMMAND:-momo}" check -- cargo test"#,
        r#""$MOMO_CLI_COMMAND" check --full -- cargo test"#,
        r#""%MOMO_CLI_COMMAND%" check -- cargo test"#,
        "& $env:MOMO_CLI_COMMAND check -- cargo test",
        "pwsh -Command '& $env:MOMO_CLI_COMMAND check -- cargo test'",
        r#"cd app && "${MOMO_CLI_COMMAND:-momo}" check -- cargo test"#,
    ] {
        let check =
            check::parse(&json!({"command":command}), root).unwrap_or_else(|| panic!("{command}"));
        assert!(
            matches!(check.command, Some(SessionCommand::Wrapped(inner)) if inner == "cargo test")
        );
        assert_eq!(
            check.cwd,
            if command.starts_with("cd ") {
                root.join("app")
            } else {
                root.to_owned()
            }
        );
    }
    for command in [
        r#""$OTHER" check -- cargo test"#,
        r#""${MOMO_CLI_COMMAND:-other}" check -- cargo test"#,
        "& $env:OTHER check -- cargo test",
        r#""%OTHER%" check -- cargo test"#,
        r#""$MOMO_CLI_COMMAND" check -- cargo test $FLAGS"#,
        r#""$MOMO_CLI_COMMAND" check -- cargo test && cargo check"#,
        "cargo check && & $env:MOMO_CLI_COMMAND check -- cargo test",
        "& $env:MOMO_CLI_COMMAND check -- cargo test; exit 0",
        r#""${MOMO_CLI_COMMAND:-momo}" check -- cargo test --no-run"#,
        r#""${MOMO_CLI_COMMAND:-momo}" check -- cargo test --token fixture-secret"#,
        r#""${MOMO_CLI_COMMAND:-momo}" check status"#,
    ] {
        assert!(
            check::parse(&json!({"command":command}), root).is_none(),
            "{command}"
        );
    }
}

#[test]
fn shell_wrappers_do_not_make_unsafe_steps_or_private_paths_verifiable() {
    let root = Path::new("/private/workspace");
    assert_eq!(
        source_file(r".\src\lib.rs", root).as_deref(),
        Some("src/lib.rs")
    );
    for command in [
        "momo check -- cargo test --no-run",
        "cargo test && cargo check --help",
        "cargo fmt && cargo test",
        "momo check status && cargo check",
        "cargo test && true",
        "echo cargo test && cargo check",
        "cd .. && cargo test",
        "cargo test && cd app",
        "cargo test && cargo check --manifest-path=/other/Cargo.toml",
        "cargo test && cargo check | cat",
        "cargo test && cargo check || true",
        "cargo test &&\n cargo check",
        "cargo test && ",
        "momo check -- echo test",
        "momo check -- cargo test -- --list",
    ] {
        assert!(
            check::parse(&json!({"command":command}), root).is_none(),
            "{command}"
        );
    }
    for args in [
        json!({"command":RUN,"workdir":"../outside"}),
        json!({"command":RUN,"Cwd":"/other/project"}),
        json!({"command":RUN,"async":true}),
        json!({"command":RUN,"run_in_background":true}),
    ] {
        assert!(check::parse(&args, root).is_none(), "{args}");
    }
    for file in [
        "secret.json",
        "prod/credentials.yaml",
        "docs/.env.md",
        "api-key.toml",
        "id_rsa.txt",
        "secrets/config.yml",
    ] {
        assert!(source_file(file, root).is_none(), "{file}");
    }
}

#[tokio::test]
async fn separate_verified_repairs_promote_once_with_reciprocal_links() {
    use super::super::tests::Fixture;
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    for id in ["run-one", "run-one", "run-two"] {
        let mut tracker = Tracker::default();
        run(&mut tracker, "failed", RUN, true, FAILED);
        edit(&mut tracker, "edit");
        run(&mut tracker, id, RUN, false, PASSED);
        let (run, lesson) = tracker.proposals(false).pop().unwrap();
        ctx.verified_recovery("repair parser", lesson, &run)
            .await
            .unwrap();
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        if id == "run-one" {
            assert!(ctx.home_skill_documents().await.is_empty());
        }
    }
    let docs = ctx.home_skill_documents().await;
    assert_eq!(docs.len(), 1, "{docs:?}");
    let (name, body) = &docs[0];
    assert!(body.contains("Procedure") && body.contains("E0308"));
    assert!(!body.contains("run-one") && !body.contains("private"));
    let path = format!("skills/{name}/SKILL.md");
    let graph = fixture
        .read(json!({"op":"links","path":path}))
        .await
        .unwrap();
    let lesson = graph["backlinks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|link| link["source"].as_str())
        .find(|source| source.starts_with("lessons/"))
        .unwrap();
    assert!(body.contains(&format!("[[{lesson}]]")));
}

#[test]
fn foreground_commands_cover_native_test_runners_and_powershell_without_shell_escapes() {
    let root = std::env::current_dir().unwrap();
    for (cmd, output) in [
        (
            "cargo test --locked -p app",
            "test result: ok. 2 passed; 0 failed",
        ),
        (
            "cargo clippy --all-targets -- -D warnings",
            "Finished dev profile",
        ),
        ("cargo check --quiet", ""),
        ("cd native/momo && cargo test --locked", "2 passed"),
        ("bunx vitest run components", "Tests 3 passed (3)"),
        ("bun run check", "All checks passed"),
        ("bun run build", "built in 1.2s"),
        ("bun run test", "42 pass"),
        ("npm test", "2 tests passed"),
        ("yarn test", "2 passed"),
        ("pnpm test", "2 passed"),
        ("npx playwright test", "5 passed (2s)"),
        ("playwright test", "1 passed"),
        ("pytest -q", "2 passed in 0.1s"),
        ("uv run pytest", "8 passed in 0.1s"),
        ("go test ./...", "ok  example/cache 0.03s"),
        (
            "go test ./...",
            "?  example/cmd [no test files]\nok\texample/cache (cached)",
        ),
        ("dotnet test", "Passed! - Failed: 0, Passed: 4, Total: 4"),
        ("dotnet build", "Build succeeded.\n0 Error(s)"),
        (
            "powershell.exe -NoLogo -NonInteractive -Command 'cargo test'",
            "1 passed",
        ),
        ("pwsh -NoProfile -c \"& dotnet build\"", "Build succeeded."),
        (
            r#"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -Command "dotnet test""#,
            "2 passed",
        ),
        (
            r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -c "cargo check""#,
            "Finished dev profile",
        ),
    ] {
        let check = check::parse(&json!({"cmd":cmd}), &root).unwrap_or_else(|| panic!("{cmd}"));
        assert!(check.command.is_some(), "{cmd}");
        assert!(
            check.passed(&output.to_ascii_lowercase(), true),
            "{cmd} {output}"
        );
        assert!(
            !check.passed(&format!("{output}\n1 failed").to_ascii_lowercase(), true),
            "{cmd}"
        );
    }
    assert!(
        check::parse(
            &json!({"command":["pwsh","-NoProfile","-Command","go test ./..."]}),
            &root
        )
        .is_some()
    );
    assert!(
        check::parse(
            &json!({"command":[r"C:\Program Files\PowerShell\7\pwsh.exe","-c","dotnet test"]}),
            &root
        )
        .is_some()
    );
    let go = check::parse(&json!({"command":"go test ./..."}), &root).unwrap();
    assert!(!go.passed("?  example/cmd [no test files]", true));
    assert!(!go.passed("ok  example/cmd [no tests to run]", true));
    for args in [
        json!({"cmd":"pwsh -Command 'echo cargo test'"}),
        json!({"cmd":"pwsh -Command 'cargo test; exit 0'"}),
        json!({"cmd":"powershell.exe -Command \"cargo test | Out-Null\""}),
        json!({"cmd":"pwsh -File scripts/tests.ps1"}),
        json!({"cmd":"pwsh -Command 'Start-Job {cargo test}'"}),
        json!({"cmd":"dotnet test --list-tests"}),
        json!({"cmd":"cargo check --dry-run"}),
        json!({"cmd":"pytest --fixtures"}),
        json!({"cmd":"bunx playwright test --list"}),
        json!({"cmd":"go test -list ."}),
        json!({"cmd":"go test -list=."}),
        json!({"cmd":"cd src\n&& cargo test"}),
        json!({"cmd":"cd src &&\ncargo test"}),
        json!({"cmd":"cd /outside && cargo test"}),
        json!({"cmd":"cd .; echo cargo test && cargo test"}),
        json!({"cmd":r"C:\elsewhere\pwsh.exe -Command 'cargo test'"}),
        json!({"cmd":"cargo test --token fixture-secret"}),
        json!({"cmd":"cargo test","isBackground":true}),
        json!({"cmd":"cargo test","run_in_background":true}),
        json!({"cmd":"cargo test","server":"third-party"}),
        json!({"cmd":"cargo test","workdir":"../elsewhere"}),
    ] {
        assert!(check::parse(&args, &root).is_none(), "{args}");
    }
}

#[test]
fn every_reported_exit_and_completion_flag_must_agree() {
    for mut result in [
        json!({"exitCode":1}),
        json!({"exit_code":null}),
        json!({"ExitCode":"0"}),
        json!({"status":"running"}),
        json!({"success":false}),
        json!({"truncated":true}),
        json!({"aborted":true}),
        json!({"jobId":"background"}),
    ] {
        let mut tracker = Tracker::default();
        edit(&mut tracker, "edit");
        start(&mut tracker, "run", "Bash", json!({"command":RUN}));
        result["details"] = json!({"exitCode":0});
        result["content"] = json!([{"type":"text","text":PASSED}]);
        tracker.observe(
            CLAUDE,
            &json!({
                "type":"tool_execution_end","toolCallId":"run","toolName":"Bash","isError":false,
                "result":result,
            }),
            Path::new("/private/workspace"),
        );
        assert!(tracker.proposals(true).is_empty(), "{result}");
    }
}
