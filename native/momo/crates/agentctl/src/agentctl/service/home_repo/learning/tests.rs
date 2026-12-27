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
