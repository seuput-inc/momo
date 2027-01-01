use super::*;
use crate::agentctl::service::{
    Files,
    host::Caps,
    tests::{message_state, message_tab, port_for, rig_with_port},
    tuning::Tuning,
};

fn setup(root: &Path, full: bool) -> AgentControl {
    let mut tab = message_tab("a");
    tab["cwd"] = json!(root);
    let mut state = message_state(vec![tab]);
    state["fullEnabled"] = json!(full);
    rig_with_port(
        port_for(state),
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        |_, _| Err("No model or tool calls expected".into()),
    )
    .0
}

#[tokio::test(flavor = "multi_thread")]
async fn recording_and_inverse_are_bound_to_current_turn_and_exact_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join(Scope::Project.file(NAME));
    let control = setup(root, true);
    let turn = Arc::new(());
    let pin = control.host.state().tabs[0].pin();
    let record = |lesson, now| {
        tokio::task::block_in_place(|| {
            control
                .record_skill(pin.clone(), Arc::downgrade(&turn), lesson, now)
                .unwrap();
        })
    };
    let receipt = || control.skill_hub(json!({"action":"reviewReceipt","tabId":"a"}));
    let undo =
        |r: &Value| control.skill_hub(json!({"action":"undoReview","tabId":"a","id":r["id"]}));
    record(workflow::LESSONS[0], 1);
    let first = receipt().await.unwrap();
    assert_eq!(first["action"], "create");
    assert_eq!(first["added"], fs::read_to_string(&path).unwrap());
    assert!(
        control
            .skill_hub(json!({"action":"reviewReceipt","tabId":"b"}))
            .await
            .unwrap()
            .is_null()
    );
    record(workflow::LESSONS[1], COOLDOWN);
    assert_eq!(first, receipt().await.unwrap());
    record(workflow::LESSONS[0], COOLDOWN + 1);
    assert_eq!(first, receipt().await.unwrap());
    let set_pin = |pinned: bool| {
        control.skill_hub(json!({
            "action":"pin", "pinned":pinned, "name":NAME, "scope":first["scope"],
            "cwd":first["cwd"], "digest":first["digest"]
        }))
    };
    set_pin(true).await.unwrap();
    record(workflow::LESSONS[1], COOLDOWN + 1);
    assert_eq!(receipt().await.unwrap()["pinned"], true);
    assert_eq!(first["added"], fs::read_to_string(&path).unwrap());
    set_pin(false).await.unwrap();
    record(workflow::LESSONS[1], COOLDOWN + 1);
    let second = receipt().await.unwrap();
    assert_eq!(second["action"], "patch");
    assert_eq!(second["added"], format!("- {}\n", workflow::LESSONS[1]));
    assert!(undo(&first).await.is_err());
    undo(&second).await.unwrap();
    assert_eq!(first["added"], fs::read_to_string(&path).unwrap());
    assert!(receipt().await.unwrap().is_null());
    assert!(undo(&second).await.is_err());
    control.host.port().close();
}

#[tokio::test(flavor = "multi_thread")]
async fn create_undo_is_recoverable_and_edits_permissions_and_stale_turns_win() {
    for (full, edit, active) in [
        (true, false, true),
        (true, true, true),
        (false, false, true),
        (true, false, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join(Scope::Project.file(NAME));
        let control = setup(root, full);
        let pin = control.host.state().tabs[0].pin();
        let turn = Arc::new(());
        let ticket = if active {
            Arc::downgrade(&turn)
        } else {
            Weak::new()
        };
        tokio::task::block_in_place(|| control.record_skill(pin, ticket, workflow::LESSONS[0], 1))
            .unwrap();
        if full && active {
            let receipt = control.review_receipt("a", None, None).unwrap();
            if edit {
                fs::write(&path, "manual change").unwrap();
            }
            let result = control.review_receipt("a", None, receipt["id"].as_str());
            if edit {
                assert!(result.is_err());
                assert_eq!(fs::read_to_string(&path).unwrap(), "manual change");
            } else {
                result.unwrap();
                assert!(!path.exists());
                assert!(root.join(Scope::Project.disabled(NAME)).is_file());
            }
        } else {
            assert!(!path.exists());
        }
        control.host.port().close();
    }
}
