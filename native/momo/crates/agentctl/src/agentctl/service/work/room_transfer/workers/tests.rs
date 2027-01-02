use super::*;
use crate::agentctl::journal::{
    bots::BotRecord,
    items::ownership as boards,
    ownership::{Claim, Ledger, Phase},
    system_clock,
};
use crate::agentctl::service::{
    Files,
    host::Caps,
    tests::{play_main, port_for},
    tuning::Tuning,
};
use serde_json::Value;

fn item() -> ItemRecord {
    ItemRecord {
        bot: "a".into(),
        id: "task".into(),
        number: 2,
        title: "Save the checkout".into(),
        session: "home".into(),
        version: 7,
        status: "working".into(),
        work: Some(
            serde_json::from_value(json!({
                "generation": 3, "acceptedTab": "w", "session": "private-session",
                "requestedBy": "home", "effectKey": "private-effect"
            }))
            .unwrap(),
        ),
        ..Default::default()
    }
}

fn tab() -> Value {
    json!({"tabId":"w","status":"running","agentWorker":true,"sessionPath":"private-session",
        "busy":true,"busySince":1,"sessionGeneration":3,"webEdits":"clean"})
}

fn pause_fixture(
    root: &std::path::Path,
    refuse_second: bool,
) -> (
    AgentControl,
    crate::agentctl::service::tests::Asked,
    Vec<Worker>,
) {
    let state = move |first: Option<Value>| {
        let mut tabs = first.into_iter().collect::<Vec<_>>();
        if refuse_second {
            let mut second = tab();
            second["tabId"] = json!("second");
            second["sessionPath"] = json!("second-session");
            tabs.push(second);
        }
        json!({"enabled": true, "tabs": tabs})
    };
    let (port, lines) = port_for(state(Some(tab())));
    let host = port.clone();
    let asked = play_main(port.clone(), lines, move |method, args| match method {
        "command" if args["tabId"] == "second" => Ok(json!({"success":false})),
        "command" if args["command"]["type"] == "abort" => {
            let mut ready = tab();
            ready["busy"] = json!(false);
            ready["status"] = json!("ready");
            ready["closeTurn"] = json!({"pool":1,"entry":1,"turn":4});
            ready["lastRun"] = json!({"id":4,"stopReason":"aborted"});
            crate::ports::apply_state(&host, 10, &state(Some(ready)).to_string()).unwrap();
            Ok(json!({"success":true}))
        }
        "release" => {
            crate::ports::apply_state(&host, 11, &state(None).to_string()).unwrap();
            Ok(json!(true))
        }
        _ => Ok(Value::Null),
    });
    let ctl = AgentControl::new(
        port.clone(),
        Caps::default(),
        &Files {
            items: Some(root.join("items.json")),
            ..Default::default()
        },
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    ctl.bots().add(BotRecord {
        id: "a".into(),
        name: "A".into(),
        home: Some("home".into()),
        ..Default::default()
    });
    let mut first = item();
    first.work.as_mut().unwrap().review = refuse_second;
    ctl.items().add(first).unwrap();
    if refuse_second {
        let mut second = item();
        second.id = "task-2".into();
        second.number = 3;
        let work = second.work.as_mut().unwrap();
        work.session = Some("second-session".into());
        work.accepted_tab = Some("second".into());
        work.effect_key = "second-effect".into();
        ctl.items().add(second).unwrap();
    }
    let plan: Plan = serde_json::from_value(json!({
        "id":"room","target":"target","leader":"a","mapping":{"a":"a"},
        "moveBots":["a"],"paused":[],"release":[]
    }))
    .unwrap();
    let approved = ctl.transfer_workers(&plan).unwrap();
    (ctl, asked, approved)
}

#[tokio::test]
async fn transfer_1448_second_refusal_recovers_the_closed_reviewer_before_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctl, _, workers) = pause_fixture(tmp.path(), true);
    assert_eq!(workers.len(), 2);
    assert!(ctl.pause_transfer_workers(&workers, "proof").await.is_err());
    // Neither a lost tab nor a refusal on a different assignment proves exit.
    assert!(
        ctl.resume_transfer_workers(&workers, "proof", None)
            .is_err()
    );
    assert_eq!(ctl.items().get("task").unwrap().status, "waiting");
    assert_eq!(ctl.items().get("task-2").unwrap().status, "waiting");
    ctl.rollback_transfer_workers(&workers, "proof")
        .await
        .unwrap();
    let rows = ctl.items();
    let reviewer = rows.get("task").unwrap();
    assert!(
        reviewer
            .work
            .as_ref()
            .is_some_and(|w| w.review && w.released)
    );
    assert_eq!(reviewer.status, "working");
    let second = rows.get("task-2").unwrap();
    assert!(second.work.as_ref().unwrap().authorized());
    assert_eq!(second.status, "working");
    let mail = rows.first_mail("home").unwrap().unwrap();
    assert!(mail.text.contains("reviewer"));
    drop(rows);
    ctl.host.port().close();
}

#[tokio::test]
async fn transfer_1448_abort_and_close_preserve_work_then_wake_home_only_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (ctl, asked, approved) = pause_fixture(tmp.path(), false);
    assert_eq!(approved.len(), 1);
    assert!(!json!(approved).to_string().contains("private-"));
    let mut stale = approved.clone();
    stale[0].generation += 1;
    assert!(ctl.pause_transfer_workers(&stale, "proof").await.is_err());
    assert_eq!(ctl.items().get("task").unwrap().status, "working");
    ctl.pause_transfer_workers(&approved, "proof")
        .await
        .unwrap();
    ctl.verify_paused_workers(&approved, "proof").unwrap();
    assert!(ctl.verify_paused_workers(&approved, "old").is_err());
    let paused = ctl.items().get("task").unwrap().clone();
    assert!(paused.work.as_ref().unwrap().released);
    assert_eq!(paused.status, "waiting");
    assert_eq!(paused.links[0].target, "private-session");
    let calls = asked.lock().unwrap().clone();
    assert_eq!(
        calls
            .iter()
            .filter(|(_, args)| args["command"]["type"] == "abort")
            .count(),
        1
    );
    assert_eq!(
        calls
            .iter()
            .filter(|(method, _)| method == "release")
            .count(),
        1
    );
    assert!(
        !calls
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "deleteSession" | "removeSafeWorktree"))
    );
    // Export removes owner request IDs and import strips worker authority.
    // Neither may destroy the versioned transfer receipt on the status event.
    let target = tempfile::tempdir().unwrap();
    let claim = Claim {
        operation: "a".repeat(64),
        digest: "b".repeat(64),
        peer: "source".into(),
        room: "room".into(),
        bots: BTreeSet::from(["a".to_owned()]),
    };
    let data = boards::capture_for_move(tmp.path(), &ctl.items(), &claim.bots).unwrap();
    let mut imported = Items::new(Some(target.path().join("items.json"))).unwrap();
    Ledger::decide(target.path(), &claim, Phase::Reserved).unwrap();
    boards::install(target.path(), &mut imported, &claim, &data).unwrap();
    assert!(imported.get("task").is_none());
    Ledger::decide(target.path(), &claim, Phase::Active).unwrap();
    assert!(approved[0].paused(imported.get("task").unwrap(), "proof", true));
    // Publication may temporarily hide a board while its attachments are
    // unavailable. Never mark this receipt complete or commit a partial wake.
    let mut batch = approved.clone();
    let mut hidden = approved[0].clone();
    hidden.item = "unavailable".into();
    batch.push(hidden);
    assert!(ctl.resume_transfer_workers(&batch, "proof", None).is_err());
    assert_eq!(ctl.items().get("task").unwrap(), &paused);
    assert!(!ctl.items().mail_wakes_session("home").unwrap());
    // A refusal before publication rolls back only the approved item.
    for _ in 0..2 {
        ctl.resume_transfer_workers(&approved, "proof", None)
            .unwrap();
    }
    ctl.recover_released_workers().unwrap();
    let rows = ctl.items();
    let resumed = rows.get("task").unwrap();
    assert_eq!(resumed.version, 9);
    assert_eq!(resumed.status, "working");
    assert_eq!(resumed.work, paused.work);
    assert!(rows.mail_wakes_session("home").unwrap());
    drop(rows);
    ctl.host.port().close();
}

#[test]
fn transfer_1448_manual_wait_question_or_reassignment_cannot_be_resumed() {
    let tab: ControlTab = serde_json::from_value(tab()).unwrap();
    let mut row = item();
    let worker = Worker::new(&row, row.work.as_ref().unwrap(), &tab, false, None);
    worker.pause(&mut row, "approved", 1.);
    row.work = None;
    row.snoozed_until = Some(FROZEN.into());
    assert!(worker.paused(&row, "approved", true));
    for change in ["manual", "question", "edit", "snooze", "replacement"] {
        let mut changed = row.clone();
        match change {
            "manual" => {
                changed.wait.as_mut().unwrap().text =
                    super::super::super::items::PAUSED_WORKER.into()
            }
            "question" => changed.status = "needs_you".into(),
            "edit" => changed.version += 1,
            "snooze" => changed.snoozed_until = None,
            _ => changed.work = item().work,
        }
        assert!(!worker.paused(&changed, "approved", true), "{change}");
    }
    let mail = worker.resume(&mut row, "approved", Some("source"), 2.);
    assert_eq!(row.status, "working");
    assert!(row.snoozed_until.is_none());
    assert_eq!(row.links[0].device.as_deref(), Some("source"));
    assert_eq!(mail.kind, MailKind::Blocked);
    assert!(!worker.paused(&row, "approved", true));
}

#[tokio::test]
async fn transfer_1448_refused_abort_keeps_live_assignment_without_second_dispatch() {
    let (port, lines) = port_for(json!({"enabled":true,"tabs":[tab()]}));
    let asked = play_main(port.clone(), lines, |_, _| Ok(json!({"success":false})));
    let ctl = AgentControl::new(
        port.clone(),
        Caps::default(),
        &Files::default(),
        Tuning::default(),
        system_clock(),
    )
    .unwrap();
    ctl.bots().add(BotRecord {
        id: "a".into(),
        name: "A".into(),
        home: Some("home".into()),
        ..Default::default()
    });
    let row = ctl.items().add(item()).unwrap();
    let tab: ControlTab = serde_json::from_value(tab()).unwrap();
    let workers = [Worker::new(
        &row,
        row.work.as_ref().unwrap(),
        &tab,
        false,
        None,
    )];
    assert!(ctl.pause_transfer_workers(&workers, "proof").await.is_err());
    assert_eq!(ctl.items().get("task").unwrap().status, "waiting");
    ctl.resume_transfer_workers(&workers, "proof", None)
        .unwrap();
    let items = ctl.items();
    let active = items.get("task").unwrap();
    assert_eq!(active.status, "working");
    assert_eq!(active.work, row.work);
    assert!(!items.mail_wakes_session("home").unwrap());
    assert!(
        !asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| method == "release")
    );
    drop(items);
    port.close();
}

#[test]
fn transfer_1448_remote_link_follows_its_host_when_it_becomes_local() {
    let mut row = item();
    row.work.as_mut().unwrap().device = Some("target".into());
    row.links.push(ItemLink {
        kind: "session".into(),
        target: "private-session".into(),
        ..Default::default()
    });
    let mut remote: ControlTab = serde_json::from_value(tab()).unwrap();
    remote.device = Some("target".into());
    let worker = Worker::new(&row, row.work.as_ref().unwrap(), &remote, true, None);
    worker.pause(&mut row, "proof", 1.);
    assert_eq!(row.links.len(), 1);
    assert_eq!(row.links[0].device.as_deref(), Some("target"));
    row.work = None;
    row.snoozed_until = Some(FROZEN.into());
    assert!(worker.paused(&row, "proof", true));
    worker.resume(&mut row, "proof", Some("source"), 2.);
    assert!(row.links[0].device.is_none());
}
