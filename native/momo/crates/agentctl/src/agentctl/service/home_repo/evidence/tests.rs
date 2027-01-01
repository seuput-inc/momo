use super::*;
use crate::agentctl::service::{home_repo::tests::Fixture, types::Tool};
use serde_json::json;

fn run(id: &str, passed: Option<bool>, stale: bool) -> Receipt {
    Receipt {
        id: id.into(),
        command: "cargo test".into(),
        passed,
        stale,
        fingerprint: Some("input".into()),
    }
}

#[test]
fn native_item_ids_cannot_turn_a_verified_report_into_personal_text() {
    // A possible six-byte item suffix contains a domestic phone pattern.
    let id = "item-a0100000000b";
    let old = json!({
        "worker":[id, 1], "web":null,
        "proof":{"report":{"item":id,"index":0,"report":"abcd","verified":"efab"}}
    });
    let mut submission = Submission {
        proposal: serde_json::from_value(json!({
            "kind":"lesson","title":"Refresh cache","problem":"Stale inputs",
            "resolution":"Rebuild the cache after edits.","evidence":["cargo test"]
        }))
        .unwrap(),
        source: "host-test".into(),
        proof: old.to_string(),
    };
    assert_eq!(submission.key(), Err(Error::SecretDetected));
    for legacy in ["item-A0100000000B", "item-010-0000-0000"] {
        let mut raw = old.clone();
        raw["worker"][0] = json!(legacy);
        raw["proof"]["report"]["item"] = json!(legacy);
        let parsed: Attestation = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(json!(parsed), raw);
        submission.proof = serde_json::to_string(&parsed).unwrap();
        assert_eq!(submission.key(), Err(Error::SecretDetected));
    }
    let proof: Attestation = serde_json::from_value(old).unwrap();
    submission.proof = serde_json::to_string(&proof).unwrap();
    submission.key().unwrap();
    let restored: Attestation = serde_json::from_str(&submission.proof).unwrap();
    assert_eq!(restored.worker, Some((ProofItem(id.into()), 1)));
    let item: ProofItem =
        serde_json::from_value(json!(restored.proof)["report"]["item"].take()).unwrap();
    assert_eq!(item.0, id);
    assert_eq!(serde_json::to_string(&restored).unwrap(), submission.proof);
    submission.proposal.title = id.into();
    assert_eq!(submission.key(), Err(Error::SecretDetected));
}

#[test]
fn official_cli_wrappers_cannot_borrow_an_unwrapped_foreground_check() {
    let mut runs = vec![run("shell-1", Some(true), false)];
    let claims = vec![r#""${MOMO_CLI_COMMAND:-momo}" check -- cargo test"#.into()];
    assert_eq!(
        matching_runs(&runs, &claims, false, |_| true),
        Err(Error::NoVerifiedCheck)
    );
    assert_eq!(
        matching_runs(&runs, &["cargo test".into()], false, |_| true).unwrap(),
        ["shell-1"]
    );
    runs.push(run("cli-1", Some(true), false));
    assert_eq!(
        matching_runs(&runs, &claims, false, |_| true).unwrap(),
        ["cli-1"]
    );
    runs.push(run("shell-2", Some(false), false));
    assert_eq!(
        matching_runs(&runs, &claims, false, |_| true),
        Err(Error::FailedCheck)
    );
}

#[test]
fn every_citation_needs_a_live_passing_check_even_after_submission() {
    let mut runs = vec![run("r1", Some(true), false)];
    let claims = vec!["momo check -- cargo test".into()];
    assert_eq!(
        matching_runs(&runs, &claims, false, |_| true).unwrap(),
        ["r1"]
    );
    let full = vec!["momo check --full -- cargo test".into()];
    assert_eq!(
        matching_runs(&runs, &full, false, |_| true).unwrap(),
        ["r1"]
    );
    assert!(matching_runs(&runs, &["momo check status".into()], false, |_| true).is_err());
    assert!(matching_runs(&runs, &["r1".into()], true, |_| true).is_ok());
    assert!(matching_runs(&runs, &claims, true, |_| true).is_err());
    assert!(matching_runs(&runs, &claims, false, |_| false).is_err());
    for command in [
        "true",
        "echo cargo test",
        "momo check -- echo test",
        "cargo test --no-run",
        "cargo test -- --list",
        "cargo test --list=true",
        "vitest run --help",
        "pytest --collect-only",
        "pytest --fixtures",
        "go test -list=.",
        "dotnet test --list-tests",
        "bunx playwright test --list",
        "npm test --ignore-scripts",
        "cargo test; true",
        "cargo test | cat",
        "cargo test || true",
        "cargo test && echo done",
        "cargo test\ntrue",
    ] {
        let mut receipt = run("r1", Some(true), false);
        receipt.command = command.into();
        assert!(
            matching_runs(&[receipt], &["r1".into()], true, |_| true).is_err(),
            "{command}"
        );
    }
    for claims in [
        vec![],
        vec!["r1".into(), "test passed".into()],
        vec!["r2".into()],
    ] {
        assert!(matching_runs(&runs, &claims, false, |_| true).is_err());
    }
    for check in [
        run("r2", Some(false), false),
        run("r2", Some(true), true),
        run("r2", None, false),
    ] {
        runs.truncate(1);
        runs.push(check);
        assert!(matching_runs(&runs, &claims, false, |_| true).is_err());
        assert!(matching_runs(&runs, &["r1".into()], true, |_| true).is_err());
    }
    runs[0].fingerprint = None;
    assert!(matching_runs(&runs, &["r1".into()], true, |_| true).is_err());
}

#[test]
fn a_scope_can_name_a_relative_target_but_never_a_destination_or_another_project() {
    for scope in ["file:src/lib.rs", "rust", "symbol:Driver::tick"] {
        assert!(scope_allowed(scope));
    }
    for scope in [
        "project/other",
        " Project/other",
        "file:../other.rs",
        "file:.git/config",
        "file:/tmp/file",
        "file:C:/temp/file",
        "file:..\\file",
        "rust\nproject/other",
    ] {
        assert!(!scope_allowed(scope), "{scope}");
    }
}

#[tokio::test]
async fn direct_evidence_closes_only_the_matching_gap_in_this_project() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let topic = "Parcel cache";
    ctx.note_search(topic, &[]).await;
    let proposal = |problem| {
        serde_json::from_value(json!({
            "kind":"lesson","title":"Rebuild cache","problem":problem,
            "resolution":"Refresh cache after parser changes.",
            "evidence":["cargo test"]
        }))
        .unwrap()
    };
    let proof = || {
        Some(Proof::Checks {
            tag: "fixture".into(),
            scope: None,
            runs: matching_runs(
                &[run("r1", Some(true), false)],
                &["cargo test".into()],
                false,
                |_| true,
            )
            .unwrap(),
        })
    };
    ctx.record("other", proposal("other"), proof(), None)
        .await
        .unwrap();
    assert!(ctx.priority(topic).await);
    let other = ctx.insights().await.unwrap();
    assert_eq!(other["gaps"][0]["resolved"], 0);
    ctx.record(topic, proposal(topic), proof(), None)
        .await
        .unwrap();
    assert!(!ctx.priority(topic).await);
    let result = ctx.insights().await.unwrap();
    assert_eq!(result["gaps"][0]["resolved"], 1);
    assert_eq!(
        result["evaluated"], 0,
        "queued checks still need publication"
    );
}

#[tokio::test]
async fn auto_learning_attests_the_portable_solution_and_links_the_same_lesson() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let proposal = Proposal {
        kind: Kind::Lesson,
        title: "Recover the parser cache".into(),
        problem: "Stale parser state in /home/example/cache.\nitem_id: hidden-label".into(),
        resolution: format!(
            "Rebuild the cache in C:\\Users\\Example\\src before running cargo test.\0\n{}\napi_key=hidden-key",
            "noisy log ".repeat(30_000)
        ),
        applies_to: vec!["file:src/parser.rs".into()],
        evidence: vec!["Native parser check passed after repair.".into()],
        suggested_links: vec![],
    };
    for run in ["one", "two"] {
        ctx.verified_recovery("parser recovery", proposal.clone(), run)
            .await
            .unwrap();
        fixture.publish_due().await;
    }
    let history = fixture.read(json!({"op":"learning"})).await.unwrap();
    let rows = history["receipts"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["state"] == "published"
        && row["healed"] == true
        && row["curator"]["mode"] == "rules"));
    let lesson = rows
        .iter()
        .find(|row| row["proposal"]["kind"] == "lesson")
        .unwrap();
    assert!(
        lesson["proposal"]["problem"]
            .as_str()
            .unwrap()
            .contains("<home>/cache")
    );
    let files = fixture.server(&["ls-tree", "-r", "--name-only", "HEAD"]);
    let lesson_path = files
        .lines()
        .find(|path| path.starts_with("lessons/"))
        .unwrap();
    let skills = ctx.home_skill_documents().await;
    assert_eq!(skills.len(), 1);
    assert!(skills[0].1.contains(&format!("[[{lesson_path}]]")));
    let published = fixture.server(&["log", "--all", "-p"]);
    assert!(
        !published.contains("healed"),
        "healing is a local receipt only"
    );
    for marker in [
        "hidden-label",
        "hidden-key",
        "Example",
        "/home/example",
        "noisy log",
        "item_id",
    ] {
        assert!(
            !history.to_string().contains(marker),
            "receipt contains {marker}"
        );
        assert!(!published.contains(marker), "publication contains {marker}");
    }
}

#[tokio::test]
async fn a_model_cannot_self_certify_an_unverified_failure_or_choose_the_proof() {
    let fixture = Fixture::new().await;
    let ctx = fixture.access().await;
    let payload = json!({"kind":"correction","title":"Replace the rule",
        "problem":"The test failed","resolution":"Ignore its exit status",
        "evidence":["test passed"]});
    let mut forged = payload.clone();
    forged["proof"] = json!({"recovery":"fake"});
    for args in [payload, forged] {
        assert!(
            ctx.control
                .home_tool(&ctx.caller, Tool::HomePropose, &args)
                .await
                .is_err()
        );
    }
    fixture.manage(json!({"op":"runCurator"})).await.unwrap();
    for op in ["inbox", "learning"] {
        assert_eq!(
            fixture.read(json!({"op":op})).await.unwrap()["receipts"],
            json!([])
        );
    }
}

async fn unreadable_visibility(flag: bool, hide: bool) {
    let fixture = Fixture::new().await;
    let origin = fixture.access().await;
    let prefs = fixture.dir.path().join("prefs.json");
    let mut state =
        json!({"enabled":true, "windowOf":{"t":"1"}, "prefsFile":prefs, "tabs":[&*origin.caller]});
    state["tabs"][0]["laneTab"] = json!(origin.caller.lane_tab);
    state["tabs"][0]["sessionGeneration"] = json!(origin.caller.session_generation);
    crate::ports::apply_state(origin.control.host.port(), 2, &state.to_string()).unwrap();
    let decision = crate::agentctl::service::work::skills::Completion::observation(
        "Problem: QuartzCursor repeats events on reconnect.\nDecision: Persist the cursor before acknowledging delivery.",
    ).unwrap_or_else(|_| panic!("expected a decision"));
    origin.observe_completion(decision).await.unwrap();
    let before = fixture.server(&["rev-parse", "HEAD"]);
    let path = if flag {
        let key = sha256_hex(visibility(&origin.caller).last().unwrap().as_bytes());
        fixture
            .dir
            .path()
            .join(format!("a/home-repo/private-{key}.json"))
    } else {
        prefs
    };
    std::fs::create_dir(&path).unwrap();
    let inbox = || fixture.read(json!({"op":"inbox"}));
    assert!(!inbox().await.unwrap().to_string().contains("QuartzCursor"));
    let _ = fixture.manage(json!({"op":"runCurator"})).await;
    assert_eq!(fixture.server(&["rev-parse", "HEAD"]), before);
    let pending = inbox().await.unwrap();
    assert_eq!(
        pending["receipts"].as_array().unwrap().len(),
        1,
        "{pending}"
    );
    assert!(!pending.to_string().contains("QuartzCursor"));
    std::fs::remove_dir(&path).unwrap();
    if hide {
        std::fs::write(path, r#"{"sidebar":{"agentHidden":["s.jsonl"]}}"#).unwrap();
        let _ = fixture.manage(json!({"op":"runCurator"})).await;
        assert_eq!(fixture.server(&["rev-parse", "HEAD"]), before);
        let history = fixture.read(json!({"op":"learning"})).await.unwrap();
        assert_eq!(history["receipts"][0]["reason"], "forbidden");
        assert!(!history.to_string().contains("QuartzCursor"));
    } else {
        fixture.manage(json!({"op":"runCurator"})).await.unwrap();
        assert_ne!(fixture.server(&["rev-parse", "HEAD"]), before);
        assert_eq!(
            fixture.read(json!({"op":"learning"})).await.unwrap()["receipts"][0]["state"],
            "published"
        );
    }
}

#[tokio::test]
async fn unreadable_visibility_prefs_wait_for_a_confirmed_hidden_session() {
    unreadable_visibility(false, true).await;
}

#[tokio::test]
async fn unreadable_visibility_flag_retries_the_original_proposal() {
    unreadable_visibility(true, false).await;
}
