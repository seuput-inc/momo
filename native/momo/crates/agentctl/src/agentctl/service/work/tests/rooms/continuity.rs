//! A room and a Home can outlive the account (or the journal) of their last turn.
use super::*;
use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore, cli_journal_id};
use crate::agent::{BackendId, ProviderCliKind, ResumeHandle, SessionSpec};

const CLI: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);
const OLD: &str = "private-previous-thread";
const OWNER: &str = "acc_fixture_gone";

fn login(root: &Scratch, offered: &str) {
    let row = |id: &str, model: &str| {
        std::fs::create_dir_all(root.0.join("accounts/fixture").join(id)).unwrap();
        json!({
            "id":id, "kind":"provider_cli", "backend":CLI, "label":id, "enabled":true,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,
                "relative_dir":format!("fixture/{id}"),"env_var":"CODEX_HOME"},
            "identity":{"email":"fixture","planTier":"fixture"},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
            "cachedModels":[{"id":model,"name":model,"provider":"openai"}]
        })
    };
    let rows = [row("wrong", "other"), row("replacement", offered)];
    std::fs::write(
        root.0.join("accounts.json"),
        json!({"version":2,"revision":1,"accounts":rows}).to_string(),
    )
    .unwrap();
}

fn saved(root: &Scratch, team: &Team, home: bool) -> ResumeHandle {
    let id = &team.ids["Ada"];
    let bot = team.control.bot_named(id).unwrap();
    let mut handle = ResumeHandle::new(CLI, OLD);
    handle.set_account_id(OWNER);
    handle.cwd = Some(bot.folder.clone().into());
    let store = JournalStore::new(root.0.join("agent-journals"));
    let journal = cli_journal_id(CLI, OLD);
    let mut header = JournalHeader::new(&journal, CLI);
    header.cwd = handle.cwd.clone();
    header.model = Some("chosen".into());
    header.metadata = handle.metadata.clone();
    header.metadata.insert("catalogNativeId".into(), OLD.into());
    store.create_new(&header).unwrap();
    store
        .append_entry(
            &journal,
            &JournalEntry::Message {
                seq: 1,
                timestamp_ms: 1,
                message: serde_json::from_value(
                    json!({"role":"user","content":"Earlier conversation"}),
                )
                .unwrap(),
            },
        )
        .unwrap();
    team.control.bots().change(id, |bot| {
        bot.sessions.push(OLD.into());
        if home {
            bot.home = Some(OLD.into());
            bot.home_handle = Some(handle.clone());
        } else {
            bot.room_chats.push(OLD.into());
        }
    });
    if !home {
        team.control.rooms().change(&team.room, |room| {
            room.threads.insert(id.clone(), OLD.into());
        });
    }
    handle
}

/// Use the adapter's real registry check. It fails before the fake main could hand off a question.
fn unregistered(root: &Scratch) -> String {
    let mut spec = SessionSpec::new(OLD, &root.0);
    spec.account_id = Some(OWNER.into());
    let error = crate::agent::backends::resolve_effective_cli_env(CLI, &spec)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("verification failed") && error.contains("is not registered"),
        "{error}"
    );
    error
}

async fn held(root: &Scratch, failure: String) -> (Team, Mails) {
    let chats = Chats::default();
    let mails = Mails::default();
    let main = bots_main(mails.clone(), fake(&chats));
    let service = Arc::new(std::sync::OnceLock::new());
    let switching = service.clone();
    let (control, asked) =
        rig_files(
            world(&chats),
            Caps::default(),
            &kept_files(root),
            move |method, args| {
                if method == "reach" && args["sessionPath"] == OLD {
                    // An ordinary wake has no handle for the removed account. Its verified handle
                    // opens the saved conversation as a waiting tab, until selectModel transfers it.
                    if args["resumeHandle"]["metadata"]["accountId"] != OWNER {
                        return Err(failure.clone());
                    }
                }
                if method == "selectModel" && args["tabId"] == tab_id(OLD) {
                    let control =
                        AgentControl(std::sync::Weak::upgrade(switching.get().unwrap()).unwrap());
                    let bot = control.bot_named("Ada").unwrap();
                    let folder = bot.folder;
                    let mut next = ResumeHandle::new(CLI, "replacement-thread");
                    next.set_account_id(args["accountId"].as_str().unwrap());
                    assert!(
                        control
                            .switched_home(&folder, OLD, "replacement-thread", Some(next.clone()))
                            .is_some()
                    );
                    if bot.home.as_deref() == Some(OLD) {
                        let mut state = world(&Chats::default());
                        let id = tab_id(OLD);
                        state["tabs"].as_array_mut().unwrap().push(tab(&id, json!({
                    "sessionPath": "replacement-thread", "nativeHandle": next, "cwd":folder
                })));
                        state["windowOf"][&id] = json!("w");
                        crate::ports::apply_state(control.host.port(), 100, &state.to_string())
                            .unwrap();
                    }
                }
                main(method, args)
            },
        );
    assert!(service.set(Arc::downgrade(&control.0)).is_ok());
    (Team::over(control, asked, chats, &["Ada"]).await, mails)
}

#[tokio::test]
async fn a_missing_owner_keeps_the_home_and_its_history() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, _) = held(&root, unregistered(&root)).await;
    let old = saved(&root, &team, true);
    assert_eq!(team.home("Ada").await, OLD);
    let bot = team.control.bot_named("Ada").unwrap();
    assert_eq!(bot.home_handle, Some(old));
    assert_eq!(bot.sessions, [OLD]);
}

#[tokio::test]
async fn opening_a_saved_home_uses_an_available_match_before_the_owner_sees_the_tab() {
    let root = Scratch::new();
    login(&root, "chosen");
    let (team, _) = held(&root, unregistered(&root)).await;
    saved(&root, &team, true);
    let id = &team.ids["Ada"];
    for _ in 0..2 {
        let shown = team
            .control
            .bots_command(json!({"action":"homeChat","id":id}))
            .await
            .unwrap();
        assert_eq!(shown["path"], "replacement-thread");
        assert_eq!(
            shown["resumeHandle"]["metadata"]["accountId"],
            "replacement"
        );
    }
    let calls = team.asked.lock().unwrap();
    assert_eq!(calls.iter().filter(|(m, _)| m == "selectModel").count(), 1);
    assert!(
        calls
            .iter()
            .any(|(m, a)| m == "selectModel" && a["modelId"] == "chosen")
    );
    assert!(
        !calls
            .iter()
            .any(|(m, _)| matches!(m.as_str(), "spawn" | "bots.createHome" | "mail"))
    );
}

#[tokio::test]
async fn an_old_home_can_be_selected_again_without_overwriting_either_chat() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, _) = held(&root, unregistered(&root)).await;
    let original = saved(&root, &team, true);
    let id = &team.ids["Ada"];
    let mut empty = ResumeHandle::new(CLI, "empty-home");
    empty.set_account_id("replacement");
    team.control.bots().change(id, |bot| {
        empty.cwd = Some(bot.folder.clone().into());
        bot.sessions.push(empty.native_id.clone());
        bot.home = Some(empty.native_id.clone());
        bot.home_handle = Some(empty.clone());
    });
    assert_eq!(team.home("Ada").await, empty.native_id);
    team.control.set_home_chat(id, OLD).await.unwrap();
    assert_eq!(team.home("Ada").await, OLD);
    let bot = team.control.bot_named(id).unwrap();
    assert_eq!(
        bot.home_handle.as_ref().unwrap().account_id(),
        original.account_id()
    );
    assert!(bot.has_session(&empty.native_id) && bot.has_session(OLD));
}

#[tokio::test]
async fn an_unregistered_owner_waits_for_the_same_model_then_delivers_once() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, receipts) = held(&root, unregistered(&root)).await;
    saved(&root, &team, false);
    team.post("Still here?").await;
    team.until("actionable error", |t| t.last().turns[0].error.is_some())
        .await;
    let turn = team.last().turns.remove(0);
    assert!(!turn.error.as_deref().unwrap().contains(OWNER), "{turn:?}");
    assert!(turn.open() && !turn.delivered && !turn.awaiting_receipt);
    assert_eq!(team.thread("Ada"), OLD);
    assert!(team.record().seen.is_empty());
    login(&root, "chosen");
    team.settles().await;
    team.until("accepted", Team::turns_delivered).await;
    team.settles().await;
    assert_eq!(
        receipts
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, fresh)| *fresh)
            .count(),
        1
    );
    let asked = team.asked.lock().unwrap();
    let mails: Vec<_> = asked
        .iter()
        .filter(|(method, _)| method == "mail")
        .collect();
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].1["details"]["itemSession"], "replacement-thread");
    assert!(words(&mails[0].1).contains("Still here?"));
    assert!(asked.iter().any(|(method, args)| method == "selectModel"
        && args["accountId"] == "replacement"
        && args["modelId"] == "chosen"));
    assert!(team.last().turns[0].error.is_none());
}

#[tokio::test]
async fn only_its_own_cancel_withdraws_a_saved_question_and_leaves_the_next_one() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, receipts) = held(&root, unregistered(&root)).await;
    saved(&root, &team, false);
    team.post("Held").await;
    team.until("saved", |t| t.last().turns[0].error.is_some())
        .await;
    let seq = team.last().seq;
    team.post("Next").await;
    let id = &team.ids["Ada"];
    team.command(json!({"action":"roomStop","id":team.room}))
        .await;
    assert_eq!(team.record().open_turns(Some(id)).count(), 2);
    let cancel = json!({"action":"roomStop","id":team.room,"bot":id,"seq":seq});
    team.command(cancel.clone()).await;
    team.command(cancel).await;
    assert_eq!(team.record().messages[0].turns[0].state, "stopped");
    assert!(team.last().turns[0].open());
    login(&root, "chosen");
    team.until("next delivered", Team::turns_delivered).await;
    team.settles().await;
    assert_eq!(
        receipts
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, fresh)| *fresh)
            .count(),
        1
    );
    let calls = team.asked.lock().unwrap();
    let mails: Vec<_> = calls
        .iter()
        .filter(|(method, _)| method == "mail")
        .collect();
    assert_eq!(mails.len(), 1);
    assert!(words(&mails[0].1).contains("Next"));
}

#[tokio::test]
async fn a_gone_room_thread_is_replaced_once_without_touching_home() {
    let root = Scratch::new();
    accounts(&root);
    let (team, receipts) = held(&root, "[tab_closed] This session's tab is gone.".into()).await;
    let home = team.home("Ada").await;
    let id = &team.ids["Ada"];
    team.control.bots().change(id, |bot| {
        bot.sessions.push(OLD.into());
        bot.room_chats.push(OLD.into());
    });
    team.control.rooms().change(&team.room, |room| {
        room.threads.insert(id.clone(), OLD.into());
    });
    team.post("First").await;
    team.post("Second").await;
    team.settles().await;
    assert_ne!(team.thread("Ada"), OLD, "{:?}", team.turns());
    team.working(&["Ada"], 1).await;
    team.says("Ada", "Here.").await;
    team.working(&["Ada"], 2).await;
    assert_eq!(
        team.control.bot_named("Ada").unwrap().home.as_ref(),
        Some(&home)
    );
    assert!(team.mailed(&tab_id(&home)).is_empty());
    assert_eq!(
        receipts
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, fresh)| *fresh)
            .count(),
        2
    );
    let mails = team.questions("Ada");
    assert_eq!(mails.len(), 2);
    assert!(mails[0].contains("First") && mails[1].contains("Second"));
}

#[tokio::test]
async fn healthy_home_and_removed_room_owner_are_independent_on_the_paired_host() {
    let root = Scratch::new();
    login(&root, "chosen");
    let (team, receipts) = held(&root, unregistered(&root)).await;
    let id = &team.ids["Ada"];
    let mut home = ResumeHandle::new(CLI, "healthy-home");
    home.set_account_id("replacement");
    team.control.bots().change(id, |bot| {
        home.cwd = Some(bot.folder.clone().into());
        bot.home = Some(home.native_id.clone());
        bot.sessions.push(home.native_id.clone());
        bot.home_handle = Some(home.clone());
    });
    saved(&root, &team, false);
    let before = team.control.bot_home("Ada", "peer", None, false).unwrap();
    assert_eq!(before["resumeHandle"], json!(home));
    let request = json!({"id":id,"room":"paired-room","roomName":"Team","mailId":"one",
        "chat":OLD,"whole":false,"text":"Question for Ada."});
    for _ in 0..2 {
        let result = team
            .control
            .room_ask_here(&request, "peer", "Peer")
            .await
            .unwrap();
        assert_eq!(result["chat"], "replacement-thread");
    }
    assert_eq!(
        team.control.bot_home("Ada", "peer", None, false).unwrap(),
        before
    );
    assert_eq!(
        receipts
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, fresh)| *fresh)
            .count(),
        1
    );
    let calls = team.asked.lock().unwrap();
    assert!(calls.iter().any(|(m, a)| m == "selectModel"
        && a["accountId"] == "replacement"
        && a["modelId"] == "chosen"));
    assert!(
        !calls
            .iter()
            .any(|(_, a)| a["sessionPath"] == home.native_id
                || a["tabId"] == tab_id(&home.native_id))
    );
}

#[tokio::test]
async fn a_direct_message_to_a_closed_home_uses_its_saved_conversation() {
    let root = Scratch::new();
    login(&root, "chosen");
    let (team, _) = held(&root, "[tab_closed] This session's tab is gone.".into()).await;
    saved(&root, &team, true);
    let (text, failed) = run(
        &team.control,
        "momo_session_send",
        json!({"session":"bot:Ada","message":"Please answer."}),
    )
    .await;
    assert!(!failed, "{text}");
    let calls = team.asked.lock().unwrap();
    assert!(calls.iter().any(|(m, a)| m == "reach"
        && a["sessionPath"] == OLD
        && a["resumeHandle"]["nativeId"] == OLD));
    assert!(calls.iter().any(|(m, a)| m == "selectModel"
        && a["accountId"] == "replacement"
        && a["modelId"] == "chosen"));
    assert_eq!(
        calls
            .iter()
            .filter(|(m, a)| m == "command" && a["command"]["type"] == "prompt")
            .count(),
        1
    );
    assert!(
        !calls
            .iter()
            .any(|(m, _)| matches!(m.as_str(), "spawn" | "bots.createHome"))
    );
}

#[tokio::test]
async fn a_direct_message_without_a_matching_account_never_opens_a_different_home() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, _) = held(&root, unregistered(&root)).await;
    let home = saved(&root, &team, true);
    let (text, failed) = run(
        &team.control,
        "momo_session_send",
        json!({"session":"bot:Ada","message":"Question"}),
    )
    .await;
    assert!(
        failed && text.contains("Settings") && !text.contains(OWNER),
        "{text}"
    );
    assert_eq!(
        team.control.bot_named("Ada").unwrap().home_handle,
        Some(home)
    );
    assert!(
        !team
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|(m, _)| matches!(m.as_str(), "spawn" | "bots.createHome" | "selectModel"))
    );
}

fn expired_login(root: &Scratch) {
    login(root, "chosen");
    let file = root.0.join("accounts.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let mut owner = doc["accounts"][1].clone();
    owner["id"] = json!(OWNER);
    owner["storageSpec"]["relative_dir"] = json!(format!("fixture/{OWNER}"));
    owner["status"]["state"] = json!("needs_auth");
    doc["accounts"].as_array_mut().unwrap().push(owner);
    std::fs::write(file, doc.to_string()).unwrap();
}

#[tokio::test]
async fn an_expired_login_stays_bound_and_requests_sign_in_even_with_another_matching_login() {
    let root = Scratch::new();
    expired_login(&root);
    let (team, receipts) = held(&root, "Unexpected wake".into()).await;
    saved(&root, &team, false);
    team.post("One question").await;
    team.until("sign-in request", |team| {
        team.last().turns[0].error.is_some()
    })
    .await;
    let turn = &team.last().turns[0];
    let why = turn.error.as_deref().unwrap();
    assert!(
        why.contains("[needs_auth]") && !why.contains(OWNER),
        "{why}"
    );
    assert!(turn.open() && !turn.delivered);
    assert!(receipts.lock().unwrap().is_empty());
    assert!(
        !team
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "reach" | "selectModel"))
    );
}

#[tokio::test]
async fn an_expired_login_yields_to_a_new_group_pick_and_delivers_the_saved_question_once() {
    let root = Scratch::new();
    expired_login(&root);
    let (team, receipts) = held(&root, "Expected the saved conversation".into()).await;
    saved(&root, &team, false);
    team.post("Still here?").await;
    team.until("sign-in request", |team| {
        team.last().turns[0]
            .error
            .as_deref()
            .is_some_and(|why| why.contains("[needs_auth]"))
    })
    .await;
    assert!(receipts.lock().unwrap().is_empty());
    team.command(
        json!({"action":"roomModel", "id":team.room, "model":{"backend":CLI,"modelId":"other"}}),
    )
    .await;
    team.settles().await;
    team.until("saved question delivered", Team::turns_delivered)
        .await;
    team.settles().await;
    let calls = team.asked.lock().unwrap();
    let mut switches = calls.iter().filter(|(method, _)| method == "selectModel");
    let (_, pick) = switches.next().unwrap();
    assert_eq!(pick["modelId"], "other");
    assert_eq!(pick["accountId"], "wrong");
    assert!(switches.next().is_none());
    assert_eq!(receipts.lock().unwrap().len(), 1);
    assert!(team.last().turns[0].error.is_none());
}

#[tokio::test]
async fn an_expired_login_without_a_pending_pick_still_reaches_turn_start_rotation() {
    use crate::usage::rotation;
    let root = Scratch::new();
    expired_login(&root);
    let (team, _) = held(&root, "Unexpected wake".into()).await;
    let handle = saved(&root, &team, true);
    let bot = team.control.bot_named("Ada").unwrap();
    let req = rotation::Request {
        account_id: OWNER.into(),
        model: Some("chosen".into()),
        ..Default::default()
    };
    let registry = crate::accounts::registry_for_dir(&root.0);
    let decision = rotation::registered_for_worker(&registry, &req, None).unwrap();
    assert_eq!(decision["action"], "switch");
    assert_eq!(decision["accountId"], "replacement");
    assert_eq!(req.selected_model(&decision).unwrap().0, "chosen");
    let change = team.control.bot_model_for_turn(
        &bot.folder,
        OLD,
        &tab_id(OLD),
        Some(&handle),
        Some("chosen"),
    );
    assert!(change.unwrap().is_none());
}

#[tokio::test]
async fn a_paired_direct_message_recovers_on_the_owner_even_with_a_partial_reach_list() {
    let root = Scratch::new();
    login(&root, "chosen");
    let (team, _) = held(&root, unregistered(&root)).await;
    saved(&root, &team, true);
    let id = &team.ids["Ada"];
    team.control.bots().change(id, |bot| {
        bot.all_paired = Some(false);
        bot.reach = vec!["listed".into()];
    });
    let blocked = team
        .control
        .message_bot_home("Ada", "", None, true)
        .await
        .unwrap_err();
    assert!(blocked.message().contains("identify itself"));
    assert!(
        !team
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|(method, _)| matches!(method.as_str(), "reach" | "selectModel"))
    );
    let answer = team
        .control
        .message_bot_home("Ada", "unlisted", None, true)
        .await
        .unwrap();
    assert_eq!(answer["path"], "replacement-thread");
    let repeated = team
        .control
        .message_bot_home("Ada", "listed", None, true)
        .await
        .unwrap();
    assert_eq!(repeated, answer);
    let calls = team.asked.lock().unwrap();
    assert_eq!(calls.iter().filter(|(m, _)| m == "selectModel").count(), 1);
}

#[tokio::test]
async fn a_failed_start_from_an_older_version_can_be_retried_once_for_that_member_only() {
    use crate::agentctl::journal::rooms::RoomTurn;
    let root = Scratch::new();
    login(&root, "chosen");
    let raw = unregistered(&root);
    let (team, receipts) = held(&root, raw.clone()).await;
    saved(&root, &team, false);
    let id = &team.ids["Ada"];
    team.control.rooms().change(&team.room, |room| {
        room.post(RoomMessage {
            id: "original".into(),
            author: "owner".into(),
            text: "Same question".into(),
            turns: vec![
                RoomTurn {
                    bot: id.clone(),
                    name: "Ada".into(),
                    state: "failed".into(),
                    delivered: true,
                    error: Some(raw),
                    ..RoomTurn::default()
                },
                RoomTurn {
                    bot: "other".into(),
                    state: "replied".into(),
                    delivered: true,
                    posted: true,
                    ..RoomTurn::default()
                },
            ],
            ..Default::default()
        });
    });
    let seq = team.last().seq;
    let post = team
        .record()
        .messages
        .posts()
        .last()
        .unwrap()
        .public()
        .clone();
    assert!(!post.to_string().contains(OWNER));
    assert_eq!(post["turns"][0]["retryable"], true);
    team.settles().await;
    assert!(receipts.lock().unwrap().is_empty());
    let again = json!({"action":"roomRetry","id":team.room,"seq":seq,"bot":id});
    tokio::join!(team.command(again.clone()), team.command(again.clone()));
    team.until("one retry delivered", Team::turns_delivered)
        .await;
    team.command(again).await;
    team.settles().await;
    let turns = team.last().turns;
    assert!(turns[0].owner_retry && turns[0].delivered);
    assert!(turns[1].posted && !turns[1].owner_retry);
    let received = receipts.lock().unwrap();
    assert_eq!(received.iter().filter(|(_, fresh)| *fresh).count(), 1);
    assert!(received[0].0.ends_with("-retry"));
    assert_eq!(team.record().messages.len(), 1);
    assert!(
        !RoomTurn {
            state: "failed".into(),
            delivered: true,
            error: Some("This session's tab is gone.".into()),
            ..Default::default()
        }
        .can_retry_start()
    );
}

#[tokio::test]
async fn a_remote_question_waits_on_its_host_and_recovers_under_its_original_receipt() {
    let root = Scratch::new();
    login(&root, "other");
    let (team, receipts) = held(&root, unregistered(&root)).await;
    saved(&root, &team, false);
    let request = json!({"id":team.ids["Ada"],"room":"room-away","roomName":"Team",
        "chat":OLD,"whole":false,"text":"Are you there?","mailId":"original","collectPosts":true});
    let accepted = team
        .control
        .room_ask_here(&request, "peer", "Peer")
        .await
        .unwrap();
    assert_eq!(accepted["asked"], true);
    let status = team.control.room_ask_state(&request, "peer").await.unwrap();
    assert_eq!(status["over"], false);
    assert!(
        status["error"]
            .as_str()
            .is_some_and(|e| e.contains("[needs_account]"))
    );
    assert!(receipts.lock().unwrap().is_empty());
    login(&root, "chosen");
    for _ in 0..3 {
        team.control.room_ask_state(&request, "peer").await.unwrap();
    }
    let received = receipts.lock().unwrap();
    assert_eq!(received.iter().filter(|(_, fresh)| *fresh).count(), 1);
    assert!(received.iter().all(|(id, _)| id == "original"));
}
