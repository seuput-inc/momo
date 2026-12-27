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
fn every_citation_needs_a_live_passing_check_even_after_submission() {
    let mut runs = vec![run("r1", Some(true), false)];
    let claims = vec!["momo check -- cargo test".into()];
    assert_eq!(
        matching_runs(&runs, &claims, false, |_| true).unwrap(),
        ["r1"]
    );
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
            runs: matching_runs(
                &[run("r1", Some(true), false)],
                &["cargo test".into()],
                false,
                |_| true,
            )
            .unwrap(),
        })
    };
    ctx.record("other", proposal("other"), proof())
        .await
        .unwrap();
    assert!(ctx.priority(topic).await);
    let other = ctx.insights().await.unwrap();
    assert_eq!(other["gaps"][0]["resolved"], 0);
    ctx.record(topic, proposal(topic), proof()).await.unwrap();
    assert!(!ctx.priority(topic).await);
    let result = ctx.insights().await.unwrap();
    assert_eq!(result["gaps"][0]["resolved"], 1);
    assert_eq!(
        result["evaluated"], 0,
        "queued checks still need publication"
    );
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
