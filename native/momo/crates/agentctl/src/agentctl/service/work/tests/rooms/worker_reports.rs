//! A report is input to a fresh room turn, never itself a public post.
use super::*;
use crate::agentctl::journal::bots::{BotWorker, WorkerOrigin};
use crate::agentctl::journal::rooms::GroupOrigin;
use crate::agentctl::rules::mail::{Mail, MailKind};

const WORKER: &str = "worker01";
const SESSION: &str = "/s/worker01.jsonl";

impl Team {
    fn worker_for(&self, bot: &str, chat: &str) -> Option<GroupOrigin> {
        let id = &self.ids[bot];
        let origin = self.control.group_origin(chat, id);
        let worker = BotWorker {
            session: SESSION.to_owned(),
            origin: Some(WorkerOrigin::Opened),
            group_origin: origin.clone(),
            opened_by_session: Some(chat.to_owned()),
            ..Default::default()
        };
        assert!(self.control.bots().observe_worker(Some(id), WORKER, worker));
        origin
    }

    fn show_worker(&self, opener: &str, lost: bool) {
        let mut state = world(&self.chats);
        if lost {
            state["tabs"]
                .as_array_mut()
                .unwrap()
                .retain(|row| row["sessionPath"] != opener);
        } else {
            state["parents"][WORKER] = json!({"callerTabId":tab_id(opener)});
        }
        state["tabs"].as_array_mut().unwrap().push(tab(WORKER, json!({
            "sessionPath":SESSION, "openedBySession":opener, "agentWorker":true,
            "autoClosable":!lost, "lastRun":{"id":42,"stopReason":"stop","reply":"Verified.\nResult: ok"}
        })));
        state["windowOf"][WORKER] = json!("w");
        let version = self.version.fetch_add(1, Ordering::Relaxed);
        crate::ports::apply_state(self.control.host.port(), version, &state.to_string()).unwrap();
        self.control.mailbox.seed(WORKER, 1);
    }

    async fn worker_report(&self, kind: &str, text: &str) -> String {
        let result = self
            .control
            .run(
                WORKER,
                "momo_report",
                json!({"kind":kind,"text":text,"dispatch":"d1","id":"one"}),
                None,
            )
            .await;
        assert!(!result.is_error, "{}", result.text);
        result.text
    }
}

#[tokio::test]
async fn paused_group_recovery_stays_in_sqlite_until_resume_even_without_home() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada"]).await;
    let control = &team.control;
    let bot = &team.ids["Ada"];
    team.post("Check").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let origin = control.group_origin(&team.thread("Ada"), bot).unwrap();
    team.says("Ada", "Checking.").await;
    control.set_paused(bot, true).await.unwrap();
    let session = format!("group:{bot}");
    let mut mail = Mail::new(
        "recovery",
        "momo",
        "Momo",
        "",
        MailKind::Blocked,
        "Resume check",
        control.now(),
    );
    mail.group_origin = Some(origin);
    control
        .items()
        .commit_owner_scoped(
            vec![],
            None,
            None,
            &[(session.clone(), mail.clone())],
            &[],
            &[],
        )
        .unwrap();
    control.deliver_item_mail(&session).await;
    assert_eq!(control.items().first_mail(&session).unwrap(), Some(mail));
    assert_eq!(team.record().messages.len(), 2);

    control.set_paused(bot, false).await.unwrap();
    assert!(control.items().first_mail(&session).unwrap().is_none());
    control.deliver_item_mail(&session).await;
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Resume check"));
    team.says("Ada", "Recovered.").await;
    assert_eq!(team.last().text, "Recovered.");
    assert_eq!(team.questions("Ada").len(), 2);
}

#[tokio::test]
async fn paused_worker_reports_wait_for_a_group_turn_with_or_without_a_parent() {
    for (kind, lost) in [("done", false), ("blocked", true), ("question", true)] {
        let root = Scratch::new();
        let team = Team::new(&root, &["Ada"]).await;
        let control = &team.control;
        let bot = &team.ids["Ada"];
        let home = team.home("Ada").await;
        team.post("Check").await;
        team.working(&["Ada"], 1).await;
        team.until("delivery", Team::turns_delivered).await;
        let chat = team.thread("Ada");
        team.worker_for("Ada", &chat).unwrap();
        team.says("Ada", "Checking.").await;
        control.set_paused(bot, true).await.unwrap();
        team.show_worker(&chat, lost);
        team.worker_report(kind, "Held report").await;
        let outbox = control.host.outbox().unwrap();
        control.redeliver_mail_now().await;
        let held = outbox.kept_for(&chat);
        let report = held
            .iter()
            .find(|entry| entry.content.contains("Held report"))
            .unwrap();
        assert_eq!(team.record().messages.len(), 2);
        assert_eq!(team.questions("Ada").len(), 1);

        control.set_paused(bot, false).await.unwrap();
        assert!(!outbox.holds(&report.id));
        team.show();
        control.redeliver_mail_now().await;
        team.working(&["Ada"], 2).await;
        assert!(team.questions("Ada")[1].contains("Held report"));
        team.says("Ada", "Public answer").await;
        assert_eq!(team.last().text, "Public answer");
        assert_eq!(team.questions("Ada").len(), 2);
        assert!(team.mailed(&tab_id(&home)).is_empty());
    }
}

#[tokio::test]
async fn completed_worker_after_the_original_turn_only_publishes_the_public_answer() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada verify").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let chat = team.thread("Ada");
    assert!(team.worker_for("Ada", &chat).is_some());
    team.says("Ada", "Checking.").await;
    team.show_worker(&chat, false);
    team.worker_report("done", "private build log").await;
    assert!(
        team.worker_report("done", "private build log")
            .await
            .contains("already delivered")
    );
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("private build log"));
    team.says("Ada", "Verified.").await;
    assert_eq!(team.last().text, "Verified.");
    assert!(
        team.record()
            .messages
            .iter()
            .all(|post| !post.text.contains("private build log"))
    );
    assert!(team.mailed(&tab_id(&home)).is_empty());
    assert_eq!(team.questions("Ada").len(), 2);
}

#[tokio::test]
async fn a_worker_without_an_opener_tab_recovers_its_room_and_falls_back_only_after_deletion() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada verify").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let chat = team.thread("Ada");
    assert!(team.worker_for("Ada", &chat).is_some());
    team.says("Ada", "Checking.").await;
    team.show_worker(&chat, true);
    assert!(
        team.control
            .worker_openers(&team.control.host.state())
            .is_empty()
    );
    team.worker_report("question", "Which platform?").await;
    team.show();
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Which platform?"));
    team.says("Ada", "NO_REPLY").await;
    assert!(team.mailed(&tab_id(&home)).is_empty());
    team.command(json!({"action":"roomDelete", "id":team.room}))
        .await;
    team.show_worker(&chat, true);
    let result = team
        .control
        .run(
            WORKER,
            "momo_report",
            json!({"kind":"blocked","text":"Still waiting","dispatch":"d1","id":"two"}),
            None,
        )
        .await;
    assert!(!result.is_error, "{}", result.text);
    assert!(
        team.mailed(&tab_id(&home))
            .iter()
            .any(|m| m.contains("Still waiting"))
    );
}

#[tokio::test]
async fn home_worker_stays_private_even_while_the_same_bot_answers_the_group() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada verify").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    assert!(team.worker_for("Ada", &home).is_none());
    team.show_worker(&home, false);
    team.worker_report("done", "private Home task").await;
    team.says("Ada", "NO_REPLY").await;
    assert!(
        team.mailed(&tab_id(&home))
            .iter()
            .any(|m| m.contains("private Home task"))
    );
    assert_eq!(team.questions("Ada").len(), 1);
    assert_eq!(team.record().messages.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paired_worker_question_wakes_only_the_chat_of_its_original_group() {
    let mut three = paired::Three::new().await;
    let home = three.mini.home("Rex").await;
    three.hear();
    three.mac.group(&["Rex", "Uma"]).await;
    three.mac.post("@Rex verify").await;
    let (chat, _) = three.asked("Rex").await;
    three.mini.change_chat(&chat, |chat| chat.busy = true);
    let origin = three.mini.worker_for("Rex", &chat).unwrap();
    assert_eq!(origin.host.as_deref(), Some("Mac"));
    three.mini.answers(&chat, "Checking.").await;
    three
        .mac
        .until("first reply", |mac| mac.turn_of(1).state == "replied")
        .await;
    three.mini.show_worker(&chat, true);
    three
        .mini
        .worker_report("question", "private worker question")
        .await;
    three.mini.show();
    let (next, prompt) = three.asked("Rex").await;
    assert_eq!(next, chat);
    assert!(prompt.contains("private worker question"));
    assert!(three.mini.mailed(&tab_id(&home)).is_empty());
    assert!(
        three
            .mac
            .record()
            .messages
            .iter()
            .all(|post| !post.text.contains("private worker question"))
    );
    three.mini.answers(&next, "Verified.").await;
    assert_eq!(three.mac.last().text, "Verified.");
}

#[tokio::test]
async fn an_automatic_verdict_does_not_depend_on_a_live_parent_tab() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada verify").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let chat = team.thread("Ada");
    assert!(team.worker_for("Ada", &chat).is_some());
    team.says("Ada", "Checking.").await;
    team.show_worker(&chat, true);
    team.control.report_group_orphans().await;
    team.show();
    team.working(&["Ada"], 2).await;
    assert!(team.questions("Ada")[1].contains("Verified."));
    assert!(team.mailed(&tab_id(&home)).is_empty());
    team.says("Ada", "Passed.").await;
    assert_eq!(team.last().text, "Passed.");
}

#[tokio::test]
async fn a_numbered_home_assignment_does_not_inherit_the_previous_group() {
    let root = Scratch::new();
    let team = Team::new(&root, &["Ada", "Bo"]).await;
    let home = team.home("Ada").await;
    team.post("@Ada verify").await;
    team.working(&["Ada"], 1).await;
    team.until("delivery", Team::turns_delivered).await;
    let chat = team.thread("Ada");
    assert!(team.worker_for("Ada", &chat).is_some());
    team.says("Ada", "Checking.").await;
    team.show_worker(&home, false);
    let state = team.control.host.state();
    let caller = state
        .tabs
        .iter()
        .find(|t| t.tab_id == tab_id(&home))
        .unwrap();
    let target = state.tabs.iter().find(|t| t.tab_id == WORKER).unwrap();
    team.control.home_dispatch(caller, target).unwrap();
    assert!(team.control.worker_group(target).is_none());
    team.worker_report("done", "private new assignment").await;
    assert!(
        team.mailed(&tab_id(&home))
            .iter()
            .any(|m| m.contains("private new assignment"))
    );
    assert_eq!(team.questions("Ada").len(), 1);
}
