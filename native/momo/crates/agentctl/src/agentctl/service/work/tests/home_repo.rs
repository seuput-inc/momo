//! A worker report and a direct proposal use the very same native receipts.
//! Isolate the check store in a child, never point other tests at its runs.
use super::*;
use crate::agentctl::service::home_repo::{jit, tests::Fixture};
use momo_checks::check::{Receipts, checks_dir, key_of, run_runner};
use std::{fs, process::Command};

mod hosted;
mod shell;

const TAG: &str = "11111111111111111111111111111111";
const CHECK: &str = "cargo test --offline --lib";
const SUMMARY: &str = "Refresh the cache before verifying the result.";
const SOLUTION: &str = "Rebuild the cache and rerun the failed check";

#[derive(Clone, Copy)]
enum Scenario {
    AllAttempts,
    NoTranscriptChecks,
    FirstPass,
    HealedDirect,
    FinalPassWithMalformedReply,
    UnrelatedFailure,
    ProblemVerdict,
}

fn curator_profile(scenario: Scenario) -> tempfile::TempDir {
    let count = if matches!(scenario, Scenario::HealedDirect) {
        1
    } else {
        3
    };
    let groups: Vec<_> = (0..count)
        .map(|id| {
            json!({
                "sources":[id], "summary":SUMMARY, "points":[], "links":[],
                "mergeInto":null, "supersedes":null
            })
        })
        .collect();
    let answer = json!({"groups":groups});
    let mut reply = format!("```json\n{answer}\n```");
    if matches!(scenario, Scenario::FinalPassWithMalformedReply) {
        reply.push_str("\nExtra prose");
    }
    if matches!(scenario, Scenario::HealedDirect) {
        return crate::sidecar::single_shot::use_test_curator(reply, |prompt| {
            let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
            assert_eq!(input["proposals"].as_array().unwrap().len(), 1);
            assert_eq!(
                input["proposals"][0]["resolution"],
                "Rebuild <home>/cache and run the check again."
            );
            for private in [
                TAG,
                CHECK,
                "sensitive-fixture",
                "PRIVATE KEY",
                "session_id",
                "/Users/",
            ] {
                assert!(!prompt.contains(private));
            }
        });
    }
    crate::sidecar::single_shot::use_test_curator(reply, |prompt| {
        let input: Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
        assert_eq!(input["proposals"].as_array().unwrap().len(), 3);
        assert!(prompt.contains(SOLUTION));
        for private in [TAG, CHECK, "internal-report-detail"] {
            assert!(!prompt.contains(private));
        }
    })
}

// Seed only the launch record that the CLI hands to its detached process.
// The real runner executes the suite and computes every verdict and digest.
fn check(work: &Path, id: &str, pass: bool) {
    check_for(work, id, pass, TAG)
}

fn check_for(work: &Path, id: &str, pass: bool, tag: &str) {
    let argv: Vec<_> = CHECK.split_whitespace().map(str::to_owned).collect();
    let run = checks_dir().join("runs").join(id);
    fs::create_dir_all(&run).unwrap();
    fs::write(run.join("log"), "").unwrap();
    fs::write(
        run.join("run.json"),
        json!({
            "id": id, "key": key_of(work, work, &argv), "root": work, "cwd": work,
            "argv": argv, "runner": "cargo test", "state":"starting", "session": tag,
            "started":momo_base::clock::wall_ms(), "pid":0, "dirty":false, "changed_during":[],
            "plan":{"mode":"full","reason":"","evidence":[]},
            "reused":0, "ran":0, "failed":0, "saved_ms":0, "light":true
        })
        .to_string(),
    )
    .unwrap();
    let exit = run_runner(id);
    let log = fs::read_to_string(run.join("log")).unwrap();
    assert_eq!(exit == 0, pass, "{log}");
    assert!(
        log.contains(if pass { "1 passed" } else { "1 failed" }),
        "{log}"
    );
    let receipts = Receipts::read().for_session(tag);
    let last = receipts.last().unwrap();
    assert_eq!(last.passed, Some(pass), "{log}");
    assert!(!last.stale && last.fingerprint.is_some(), "{log}");
}

fn isolated_child() -> bool {
    const CHILD: &str = "MOMO_TEST_HOME_CHECKS";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap());
        for var in momo_base::run::GIT_SELECTOR_VARS {
            child.env_remove(var);
        }
        let output = child
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, dir.path())
            .env("MOMO_CHECKS_DIR", dir.path().join("checks"))
            .env("MOMO_HEAVY_DIR", dir.path().join("heavy"))
            .env("CARGO_TARGET_DIR", dir.path().join("target"))
            .env_remove("MOMO_CHECK_RUN")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return false;
    }
    let isolated = std::path::PathBuf::from(std::env::var_os(CHILD).unwrap());
    assert_eq!(checks_dir(), isolated.join("checks"));
    true
}

#[tokio::test]
async fn checked_worker_recovery_and_direct_proposals_publish_in_one_automatic_batch() {
    exercise(Scenario::AllAttempts).await;
}

#[tokio::test]
async fn native_receipts_prove_a_report_without_transcript_checks() {
    exercise(Scenario::NoTranscriptChecks).await;
}

#[tokio::test]
async fn first_pass_report_yields_a_lesson_only_with_current_native_evidence() {
    exercise(Scenario::FirstPass).await;
}

#[tokio::test]
async fn a_workers_checked_direct_proposal_is_sanitized_before_inference() {
    exercise(Scenario::HealedDirect).await;
}

#[tokio::test]
async fn a_final_pass_and_malformed_ai_answer_preserve_all_three_proposals() {
    exercise(Scenario::FinalPassWithMalformedReply).await;
}

#[tokio::test]
async fn fixing_one_check_cannot_resolve_an_unrelated_worker_failure() {
    exercise(Scenario::UnrelatedFailure).await;
}

#[tokio::test]
async fn a_problem_verdict_cannot_supply_a_verified_lesson() {
    exercise(Scenario::ProblemVerdict).await;
}

async fn exercise(scenario: Scenario) {
    if !isolated_child() {
        return;
    }
    let root = Scratch::new();
    let work = root.0.join("work");
    fs::create_dir_all(work.join("src")).unwrap();
    fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = 'cache_test'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .unwrap();
    let source = work.join("src/lib.rs");
    let implementation = |result: &str| {
        format!(
            "fn refresh(_old: u32, _new: u32) -> u32 {{ _{result} }}\n\
             #[test] fn cache_refresh() {{ assert_eq!(refresh(1, 2), 2); }}\n"
        )
    };
    fs::write(&source, implementation("old")).unwrap();
    assert!(
        Command::new("cargo")
            .args(["generate-lockfile", "--offline"])
            .current_dir(&work)
            .status()
            .unwrap()
            .success()
    );

    let fixture = Fixture::new().await;
    let profile = curator_profile(scenario);
    let files = Files {
        bots: Some(profile.path().join("bots.json")),
        ..bot_files(&root)
    };
    let (control, _, _) = ada_in(&root, &files, Mails::default(), |_, _| None).await;
    let mut world = bot_world(&control.host.state().tabs[1].cwd);
    world["parents"] = json!({"work1":{"callerTabId":"bot1"}});
    world["windowOf"]["work1"] = json!("1");
    world["tabs"][3] = tab(
        "work1",
        json!({
            "cwd":work, "sessionPath":"/s/work.jsonl", "laneTab":"lane", "processTag":TAG, "sessionGeneration":1
        }),
    );
    crate::ports::apply_state(control.host.port(), 1, &world.to_string()).unwrap();
    control.set_home_window(|win, _| (win > 0).then(|| win.to_string()));
    control
        .connect_home_repo(fixture.home.clone(), None)
        .unwrap();
    for args in [
        json!({"action":"add","title":"Cache repair"}),
        json!({"action":"link","item":"1","session":"work1"}),
    ] {
        let reply = control.run("bot1", "momo_item", args, None).await;
        assert!(!reply.is_error, "{}", reply.text);
    }
    let tool = |name, args| control.run("work1", name, args, None);
    let problem = "Cache check failed";
    let miss = tool("momo_home_search", json!({"query":problem})).await;
    assert!(
        !miss.is_error && miss.text.contains("\"hasHits\":false"),
        "{}",
        miss.text
    );
    let proposal = |kind| {
        json!({"kind":kind,"title":"Cache refresh",
        "problem":problem,"resolution":"Rebuild the cache before checking the results.",
        "evidence":[CHECK]})
    };
    if matches!(scenario, Scenario::FirstPass) {
        let report = |id, text: &str| {
            tool(
                "momo_report",
                json!({
                    "kind":"done","id":id,"text":format!("{text}\nResult: ok"),
                    "checks":[{"command": format!("momo check --full -- {CHECK}"), "passed": true}]
                }),
            )
        };
        let solution = "Implemented cache invalidation when inputs change.";
        let unverified = report("unverified", solution).await;
        assert!(!unverified.is_error, "{}", unverified.text);
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );
        fs::write(&source, implementation("new")).unwrap();
        check(&work, "one", true);
        let sensitive = report(
            "sensitive",
            &format!("{solution}\napi_key=sensitive-fixture-key"),
        )
        .await;
        assert!(!sensitive.is_error, "{}", sensitive.text);
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );
        let verified = report("verified", solution).await;
        assert!(!verified.is_error, "{}", verified.text);
        let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
        let rows = inbox["receipts"].as_array().unwrap();
        assert_eq!(
            rows.len(),
            1,
            "{inbox}, pipeline: {}",
            fixture.read(json!({"op":"status"})).await.unwrap()["snapshot"]["automation"]["pipeline"]
        );
        assert_eq!(rows[0]["proposal"]["kind"], "lesson");
        assert!(
            rows[0]["proposal"]["resolution"]
                .as_str()
                .unwrap()
                .to_lowercase()
                .contains("cache")
        );
        assert!(!inbox.to_string().contains("sensitive-fixture"));
        control.host.port().close();
        return;
    }
    check(&work, "first", false);
    assert!(
        tool("momo_home_propose", proposal("decision"))
            .await
            .is_error
    );
    fs::write(&source, implementation("new")).unwrap();
    check(&work, "second", true);
    if matches!(scenario, Scenario::HealedDirect) {
        let mut draft = proposal("lesson");
        let private = "api_key=sensitive-fixture-key\nsession_id: sensitive-fixture-id\n\
            -----BEGIN PRIVATE KEY-----\nsensitive-fixture-pem\n-----END PRIVATE KEY-----";
        draft["resolution"] = json!(private);
        let rejected = tool("momo_home_propose", draft.clone()).await;
        assert!(rejected.is_error && !rejected.text.contains("sensitive-fixture"));
        draft["resolution"] = json!(format!(
            "{private}\nRebuild /Users/sensitive-fixture/cache and run the check again."
        ));
        let admitted = tool("momo_home_propose", draft).await;
        assert!(!admitted.is_error && admitted.text.contains("receipt"));
        fixture.publish_due().await;
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        let rows = history["receipts"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r["state"] == "rejected"));
        assert!(rows.iter().any(|r| r["state"] == "published"
            && r["healed"] == true
            && r["curator"] == json!({"mode":"ai","model":"Folio"})));
        let log = fixture.server(&["log", "--all", "-p"]);
        assert!(log.contains("run the check again"));
        for marker in ["sensitive-fixture", "PRIVATE KEY", "session_id"] {
            assert!(!history.to_string().contains(marker) && !log.contains(marker));
        }
        control.host.port().close();
        return;
    }
    // An automatic report includes both runs. A manual summary may mention
    // just the final pass. The board must keep the two original receipts.
    let mut checks = vec![json!({"command":format!("momo check -- {CHECK}"),"passed":true})];
    if !matches!(scenario, Scenario::FinalPassWithMalformedReply) {
        checks.insert(
            0,
            json!({"command":format!("momo check -- {CHECK}"),"passed":false}),
        );
    }
    if matches!(scenario, Scenario::UnrelatedFailure) {
        checks.push(json!({"command":"cargo test --doc","passed":false}));
    }
    if matches!(scenario, Scenario::NoTranscriptChecks) {
        checks.clear();
    }
    let verdict = if matches!(scenario, Scenario::ProblemVerdict) {
        "problem — more work remains"
    } else {
        "ok"
    };
    let report = tool(
        "momo_report",
        json!({
            "kind":"done","id":"verified",
            "text":format!("FAIL: cache check\nFIX: rebuild cache\ninternal-report-detail\nResult: {verdict}"),
            "checks":checks
        }),
    )
    .await;
    assert!(!report.is_error, "{}", report.text);
    let item = control
        .items()
        .visible(control.now())
        .next()
        .unwrap()
        .clone();
    let worker = item
        .events
        .iter()
        .find(|event| event.kind == "worker")
        .unwrap();
    assert_eq!(worker.text.as_deref(), Some("FAIL: cache check"));
    let book = crate::usage::book_for_dir(profile.path());
    assert!(book.assignments_snapshot().is_empty());
    if matches!(
        scenario,
        Scenario::UnrelatedFailure | Scenario::ProblemVerdict
    ) {
        assert_eq!(
            fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
            json!([])
        );
        control.host.port().close();
        return;
    }
    let mut recorded: Vec<_> = item
        .evidence
        .iter()
        .map(|row| (row.run.as_deref(), row.passed))
        .collect();
    if matches!(scenario, Scenario::FinalPassWithMalformedReply) {
        recorded.reverse();
    }
    assert_eq!(
        recorded,
        [(Some("first"), Some(false)), (Some("second"), Some(true))]
    );
    for kind in ["decision", "playbook"] {
        let reply = tool("momo_home_propose", proposal(kind)).await;
        assert!(
            !reply.is_error && reply.text.contains("receipt"),
            "{}",
            reply.text
        );
    }
    let inbox = fixture.read(json!({"op":"inbox"})).await.unwrap();
    assert_eq!(inbox["receipts"].as_array().unwrap().len(), 3, "{inbox}");
    assert!(fixture.inbox_exists());
    assert!(!inbox.to_string().contains("internal-report-detail"));
    fixture.publish_due().await;
    let assignments = book.assignments_snapshot();
    assert_eq!(assignments.len(), 1);
    assert!(assignments.contains_key("acc_a"));
    assert_eq!(
        fixture.read(json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    let tip = fixture.server(&["rev-parse", "HEAD"]);
    let rows = history["receipts"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{history}");
    let ai = matches!(
        scenario,
        Scenario::AllAttempts | Scenario::NoTranscriptChecks
    );
    let engine = if ai {
        json!({"mode":"ai","model":"Folio"})
    } else {
        json!({"mode":"rules"})
    };
    assert!(
        rows.iter()
            .all(|r| r["state"] == "published" && r["commit"] == tip && r["curator"] == engine),
        "{history}"
    );
    let index = fixture.server(&["show", "HEAD:index.md"]);
    let files = fixture.server(&["ls-tree", "-r", "--name-only", "HEAD"]);
    for folder in ["lessons/", "decisions/", "playbooks/"] {
        let path = files.lines().find(|p| p.starts_with(folder)).unwrap();
        assert!(index.contains(path), "{index}");
        let body = fixture.server(&["show", &format!("HEAD:{path}")]);
        assert_eq!(body.contains(SUMMARY), ai, "{body}");
        if folder == "lessons/" {
            assert!(body.contains(SOLUTION));
        }
        for private in [TAG, "Folio", "internal-report-detail", "acc_a"] {
            assert!(!body.contains(private) && !index.contains(private));
        }
    }
    assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "2");
    let caller = control.host.state().tabs[3].clone();
    let access = control.home_access(&caller).await.unwrap();
    let found = jit::search(&access, problem, 3, true).await.unwrap();
    let reference = jit::render(found["hits"].as_array().unwrap(), &[]).unwrap();
    assert!((1..=3).contains(&reference.versions.len()) && reference.text.len() <= 400);
    for name in ["momo_home_search", "momo_recall"] {
        let mut args = json!({"query":problem});
        if name == "momo_recall" {
            args["include_home"] = json!(true);
        }
        let result = tool(name, args).await;
        assert!(!result.is_error, "{}", result.text);
        let response: Value = serde_json::from_str(&result.text).unwrap();
        assert!(response["hits"][0]["ref"].is_string(), "{response}");
    }
    fs::write(&source, "// check is stale").unwrap();
    assert!(tool("momo_home_propose", proposal("lesson")).await.is_error);
    control.host.port().close();
}
