use super::*;
use crate::agent::journal::{CliTranscriptJournal, JournalEntry, cli_journal_id};
use crate::agent::{AgentEvent, TurnAttachment, TurnFinishReason};
use serde_json::json;
use std::sync::Arc;

const CODEX: BackendId = BackendId::ProviderCli(ProviderCliKind::Codex);

const AGY: BackendId = BackendId::ProviderCli(ProviderCliKind::Antigravity);

fn claim() -> Claim {
    Claim {
        operation: "a".repeat(64),
        digest: "b".repeat(64),
        room: "team".into(),
        peer: "test".into(),
        bots: ["bot".to_owned()].into(),
    }
}

fn bot(root: &Path) -> BotRecord {
    let folder = root.join("bots").join("bot");
    std::fs::create_dir_all(&folder).unwrap();
    BotRecord {
        id: "bot".into(),
        name: "Bot".into(),
        folder: folder.to_str().unwrap().into(),
        ..Default::default()
    }
}

fn target(root: &Path, backend: BackendId) -> Vec<BotRecord> {
    std::fs::write(
        root.join("accounts.json"),
        json!({"version":2,"revision":1,"accounts":[{
            "id":"local","kind":"provider_cli","backend":backend,"label":"local","enabled":true,
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":"codex/fixture",
            "env_var":"HOME","secret_ref":"local"}
        }]})
        .to_string(),
    )
    .unwrap();
    vec![bot(root)]
}

fn source(root: &Path, backend: BackendId) -> (IpcContext, HostState, BotRecord) {
    let ctx = IpcContext {
        user_data: Some(root.to_owned()),
        caller: serde_json::from_value(json!({"key":"fixture"})).unwrap(),
    };
    let state = HostState {
        prefs_file: Some(root.join("prefs.json").to_string_lossy().into()),
        ..Default::default()
    };
    let mut bot = bot(root);
    bot.sessions = vec!["topic".into(), "old".into()];
    bot.home = Some("old".into());
    bot.room_chats.push("topic".into());
    bot.superseded_sessions
        .insert("obsolete".into(), "topic".into());
    let store = JournalStore::new(root.join("agent-journals"));
    for name in ["topic", "old", "elsewhere"] {
        let id = cli_journal_id(backend, name);
        let mut header = JournalHeader::new(&id, backend);
        header.cwd = Some(bot.folder.clone().into());
        header.system_prompt = Some("private-staff".into());
        header
            .metadata
            .insert("accountId".into(), "source-account".into());
        header
            .metadata
            .insert("catalogNativeId".into(), name.into());
        header
            .metadata
            .insert("sessionGrants".into(), "never-copy".into());
        store.create_new(&header).unwrap();
        let image = TurnAttachment {
            name: "image.png".into(),
            mime_type: "image/png".into(),
            path: Some("/source/private".into()),
            client_message_id: Some("receipt".into()),
            data_base64: Some("YWJj".into()),
        };
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 1,
                    timestamp_ms: 10,
                    message: ConversationMessage::user_with_attachments(
                        format!("before {name}"),
                        vec![image],
                    ),
                },
            )
            .unwrap();
        let mail = SessionMail {
            key: "momo-mail:test".into(),
            details: json!({"id":"test","kind":"note","itemSession":"private-staff"}),
            content: json!("mail"),
            accepted: true,
            wake: true,
            folded: false,
            timestamp: 11,
        };
        store.append_mail(&id, &mail).unwrap();
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: 2,
                    timestamp_ms: 12,
                    message: ConversationMessage::assistant("earlier reply"),
                },
            )
            .unwrap();
    }
    (ctx, state, bot)
}

fn list(profile: &Path) -> Vec<Value> {
    let query = json!({"profile": profile, "bots":{"root":profile.join("bots"),"file":profile.join("bots.json")}, "hidden":[]});
    super::super::catalog::agent_rows(serde_json::from_value(query).unwrap()).unwrap()
}

#[tokio::test]
async fn ownership_keeps_rooms_and_home_through_first_answer_and_reopen() {
    for backend in [CODEX, AGY] {
        check_continuation(backend).await;
    }
}

fn record_turn(live: &mut CliTranscriptJournal, question: &str, answer: &str) {
    live.record_user(question, &[], None, None).unwrap();
    live.observe_event(
        &AgentEvent::TextDelta {
            text: answer.into(),
            block_index: Some(0),
        },
        None,
    )
    .unwrap();
    live.observe_event(
        &AgentEvent::TurnFinished {
            turn_id: None,
            reason: TurnFinishReason::Completed,
            resume_handle: None,
        },
        None,
    )
    .unwrap();
}

async fn check_continuation(backend: BackendId) {
    let src = tempfile::tempdir().unwrap();
    let (ctx, state, original) = source(src.path(), backend);
    let bots = &[original];
    let value = capture(&ctx, &state, bots).await.unwrap();
    assert_eq!(value, capture(&ctx, &state, bots).await.unwrap());
    for forbidden in [
        "source-account",
        "never-copy",
        "private-staff",
        "elsewhere",
        "/source/private",
    ] {
        assert!(!value.to_string().contains(forbidden));
    }
    let dst = tempfile::tempdir().unwrap();
    let p = dst.path();
    let c = claim();
    assert!(check(p, &c.bots, &value).is_err());
    let mut incoming = target(p, backend);
    check(p, &c.bots, &value).unwrap();
    assert!(install(p, &c, &mut incoming, &value).is_err());
    Ledger::decide(p, &c, Phase::Reserved).unwrap();
    let map = install(p, &c, &mut incoming, &value).unwrap();
    assert_eq!(map, install(p, &c, &mut incoming, &value).unwrap());
    let bot = &mut incoming[0];
    assert_eq!(bot.sessions, [map["topic"].clone(), map["old"].clone()]);
    assert_eq!(map["obsolete"], map["topic"]);
    assert_eq!(bot.room_chats, [map["topic"].clone()]);
    let handle = bot.home_handle.clone().unwrap();
    assert_eq!(handle.native_id, map["old"]);
    assert_eq!(handle.account_id(), Some("local"));
    assert!(crate::agent::journal::is_pending_native_id(
        &handle.native_id
    ));
    let reference = super::super::journal_ref(backend, &handle.journal_id().unwrap());
    std::fs::write(p.join("bots.json"), json!([bot]).to_string()).unwrap();
    assert!(list(p).is_empty());
    assert!(super::super::bot_journal_resume(p, &reference).is_none());
    Ledger::decide(p, &c, Phase::Active).unwrap();
    assert_eq!(list(p).len(), 1);
    assert!(rollback(p, &c).is_err());
    let store = Arc::new(JournalStore::new(p.join("agent-journals")));
    let mut live = CliTranscriptJournal::new(
        backend,
        bot.folder.clone().into(),
        None,
        Some(store.clone()),
        Some(&handle.native_id),
    )
    .with_account(Some("local".into()));
    assert!(live.handoff_pending());
    live.bind_native_id("fresh").unwrap();
    record_turn(&mut live, "after", "new answer");
    if backend == AGY {
        // The ACP adapter acknowledges its handoff separately after a successful turn.
        live.handoff_delivered().unwrap();
    }
    drop(live);
    bot.continue_session(&handle.native_id, "fresh");
    bot.home = Some("fresh".into());
    bot.home_handle.as_mut().unwrap().native_id = "fresh".into();
    std::fs::write(p.join("bots.json"), json!([bot]).to_string()).unwrap();
    assert_eq!(list(p).len(), 1);
    // Start from disk again, including the registry and the provider-confirmed ID.
    let restored: Vec<BotRecord> =
        serde_json::from_slice(&std::fs::read(p.join("bots.json")).unwrap()).unwrap();
    let next = restored[0].home_handle.as_ref().unwrap();
    let reopened = Arc::new(JournalStore::new(p.join("agent-journals")));
    let mut again = CliTranscriptJournal::new(
        next.backend,
        restored[0].folder.clone().into(),
        None,
        Some(reopened.clone()),
        Some(&next.native_id),
    )
    .with_account(Some("local".into()));
    assert!(!again.handoff_pending());
    record_turn(&mut again, "after restart", "second answer");
    drop(again);
    let destination_ctx = IpcContext {
        user_data: Some(p.to_owned()),
        caller: ctx.caller.clone(),
    };
    let destination_state = HostState {
        prefs_file: Some(p.join("prefs.json").to_string_lossy().into()),
        ..Default::default()
    };
    assert_eq!(
        preview(&destination_ctx, &destination_state, &restored).unwrap(),
        summary(&value).unwrap()
    );
    let repeated = capture(&destination_ctx, &destination_state, &restored)
        .await
        .unwrap();
    assert_eq!(repeated["bot"][0]["messages"], value["bot"][0]["messages"]);
    assert_eq!(repeated["bot"][0]["reports"], value["bot"][0]["reports"]);
    assert_eq!(summary(&repeated).unwrap(), summary(&value).unwrap());
    let id = cli_journal_id(backend, "fresh");
    let saved = reopened.portable_history(&id).unwrap();
    assert_eq!(saved.metadata[LOGICAL_CHAT], value["bot"][1]["logicalId"]);
    assert_eq!(
        saved
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        [
            "before old",
            "earlier reply",
            "after",
            "new answer",
            "after restart",
            "second answer"
        ]
    );
    assert_eq!(&saved.message_timestamps[..2], &[10, 12]);
    assert_eq!(
        saved.messages[0].attachments[0].data_base64.as_deref(),
        Some("YWJj")
    );
    assert_eq!(saved.mail_positions["momo-mail:test"], 1);
    assert!(!saved.mail["momo-mail:test"].wakes_turn());
    assert!(saved.mail["momo-mail:test"].accepted);
    assert!(saved.open_turn.is_none());
    let header = reopened.header(&id).unwrap().unwrap();
    let tokens = crate::sessions::snippet::Query::Text("before answer".into()).tokens();
    assert!(super::super::catalog::journal_match(&reopened, &header, &tokens).is_some());
    assert_eq!(
        super::super::bot_chat_journals(p, &bot.folder, "fresh")
            .owned
            .len(),
        1
    );
    assert!(capture(&ctx, &state, bots).await.unwrap() == value);
}

#[tokio::test]
async fn ownership_rejects_hidden_damaged_or_unsupported_input_and_scopes_rollback() {
    let src = tempfile::tempdir().unwrap();
    let (ctx, state, original) = source(src.path(), CODEX);
    let mut bots = [original];
    let value = capture(&ctx, &state, &bots).await.unwrap();
    let dst = tempfile::tempdir().unwrap();
    let p = dst.path();
    let mut incoming = target(p, CODEX);
    let c = claim();
    Ledger::decide(p, &c, Phase::Reserved).unwrap();
    for (field, bad) in [
        ("backend", json!(BackendId::Omp)),
        ("resumeHandle", json!({})),
        ("reports", json!([[0, {}]])),
    ] {
        let mut damaged = value.clone();
        damaged["bot"][0][field] = bad;
        assert!(check(p, &c.bots, &damaged).is_err());
    }
    let keep = super::super::catalog::saved_for_test(p, CODEX, "other");
    install(p, &c, &mut incoming, &value).unwrap();
    let mut other = c.clone();
    other.peer.push('2');
    assert!(rollback(p, &other).is_err());
    Ledger::decide(p, &c, Phase::Cancelled).unwrap();
    rollback(p, &c).unwrap();
    rollback(p, &c).unwrap();
    assert!(install(p, &c, &mut incoming, &value).is_err());
    assert_eq!(list(p)[0]["path"], keep);
    assert_eq!(
        JournalStore::new(p.join("agent-journals"))
            .list_ids()
            .unwrap()
            .len(),
        1
    );
    bots[0].sessions.push("/stock.jsonl".into());
    assert!(capture(&ctx, &state, &bots).await.is_err());
    bots[0].sessions.pop();
    let mut blocked = state.clone();
    blocked.tabs.push(
        serde_json::from_value(
            json!({"tabId":"hidden","status":"ready","sessionPath":"old","hidden":true}),
        )
        .unwrap(),
    );
    let hidden = preview(&ctx, &blocked, &bots).unwrap();
    assert_eq!(hidden["bot"].home, None);
    assert_eq!(hidden["bot"].home_reason, Some(HomeReason::Unverified));
    assert_eq!(hidden["bot"].rooms.len(), 1);
    assert!(capture(&ctx, &blocked, &bots).await.is_err());
    let blob = src
        .path()
        .join("agent-journals/images")
        .join(crate::sha256_hex(b"YWJj"));
    std::fs::write(blob, "broken").unwrap();
    // A preview needs no transcript or image access, capture checks both.
    assert_eq!(
        preview(&ctx, &state, &bots).unwrap(),
        summary(&value).unwrap()
    );
    assert!(capture(&ctx, &state, &bots).await.is_err());
}

#[tokio::test]
async fn preview_keeps_the_registered_antigravity_home_separate_from_room_replies() {
    let src = tempfile::tempdir().unwrap();
    let (ctx, state, mut original) = source(src.path(), AGY);
    let mut handle = ResumeHandle::new(AGY, "old");
    handle.set_account_id("source-account");
    original.home_handle = Some(handle);
    original.sessions.push("elsewhere".into());
    let mut empty = bot(src.path());
    empty.id = "empty".into();
    let bots = [original, empty];
    let chats = capture(&ctx, &state, &bots).await.unwrap();
    let info = preview(&ctx, &state, &bots).unwrap();
    assert_eq!(summary(&chats).unwrap(), info);
    assert_eq!(
        json!(info),
        json!({
            "bot": {"home":chats["bot"][1]["logicalId"], "rooms":[chats["bot"][0]["logicalId"]],
                "other":[chats["bot"][2]["logicalId"]], "homeReason":null},
            "empty":{"home":null,"rooms":[],"other":[],"homeReason":"notSet"},
        })
    );
    assert_eq!(capture(&ctx, &state, &bots).await.unwrap(), chats);
    let mut ambiguous = chats.clone();
    ambiguous["bot"][2]["home"] = json!(true);
    let info = summary(&ambiguous).unwrap();
    assert!(info["bot"].home.is_none());
    assert_eq!(info["bot"].home_reason, Some(HomeReason::Unverified));
    assert!(validate(&serde_json::from_value(ambiguous).unwrap()).is_err());
    let mut malformed = chats;
    malformed["bot"][1]["logicalId"] = json!("/private/source");
    assert!(summary(&malformed).is_err());
}

#[tokio::test]
async fn preview_never_promotes_another_chat_for_an_absent_or_unverifiable_home() {
    let src = tempfile::tempdir().unwrap();
    let (ctx, state, mut original) = source(src.path(), CODEX);
    original.home = None;
    let bots = std::slice::from_ref(&original);
    let chats = capture(&ctx, &state, bots).await.unwrap();
    let info = preview(&ctx, &state, bots).unwrap();
    assert_eq!(info, summary(&chats).unwrap());
    let row = &info["bot"];
    assert!(row.home.is_none());
    assert_eq!(row.home_reason, Some(HomeReason::NotSet));
    assert_eq!(row.rooms.len(), 1);
    assert_eq!(row.other.len(), 1);
    for (home, handle) in [
        (Some("unknown"), None),
        (Some("obsolete"), None),
        (Some("topic"), None),
        (Some("old"), Some(ResumeHandle::new(AGY, "old"))),
        (None, Some(ResumeHandle::new(CODEX, "old"))),
    ] {
        original.home = home.map(str::to_owned);
        original.home_handle = handle;
        let bots = std::slice::from_ref(&original);
        let info = preview(&ctx, &state, bots).unwrap();
        assert!(info["bot"].home.is_none());
        assert_eq!(info["bot"].home_reason, Some(HomeReason::Unverified));
        assert!(capture(&ctx, &state, bots).await.is_err());
    }
}
