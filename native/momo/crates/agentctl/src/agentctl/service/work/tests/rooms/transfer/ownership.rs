//! Two separate disposable profiles. Only the paired transport and provider
//! replies are simulated. The owner takes the normal preview and commit path.
use super::*;
use crate::agent::{
    BackendId, ProviderCliKind, ResumeHandle,
    backends::direct_api::ConversationMessage,
    journal::{JournalEntry, JournalHeader, JournalStore},
};
use crate::agentctl::journal::{
    bots::BotRecord,
    items::{ItemQuestion, ItemRecord, ItemWait},
    rooms::RoomFile,
};
use std::{fs, path::Path};

const MOVING: [&str; 5] = ["Alpha", "Beta", "Gamma", "Delta", "Idle"];

fn profile(root: &Scratch, host: &str) {
    accounts(root);
    let path = root.0.join("accounts.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (provider, env, model, vendor) in [
        (
            "antigravity",
            "ANTIGRAVITY_GEMINI_DIR",
            "gemini-4-neon",
            "google",
        ),
        (
            "claude_code",
            "CLAUDE_CONFIG_DIR",
            "claude-opus-5-5",
            "anthropic",
        ),
    ] {
        let dir = format!("{provider}/fixture");
        fs::create_dir_all(root.0.join("accounts").join(&dir)).unwrap();
        data["accounts"].as_array_mut().unwrap().push(json!({
            "id":format!("{host}-{provider}"),"kind":"provider_cli",
            "backend":{"kind":"provider_cli","provider":provider},
            "enabled":true,"label":provider,
            "storageSpec":{"kind":"managed_cli_home","isolated":true,"relative_dir":dir,
                           "env_var":env,"secret_ref":provider},
            "status":{"state":"ready"},"createdAtMs":1,"updatedAtMs":1,
            "cachedModels":[{"id":model,"name":model,"provider":vendor}]
        }));
    }
    fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
}

fn message(store: &JournalStore, id: &str, seq: u64, body: ConversationMessage) {
    store
        .append_entry(
            id,
            &JournalEntry::Message {
                seq,
                timestamp_ms: seq,
                message: body,
            },
        )
        .unwrap();
}

fn seed_chat(root: &Scratch, bot: &BotRecord, kind: &str) -> ResumeHandle {
    let backend = bot.backend.unwrap();
    let mut handle = ResumeHandle::new(backend, format!("fixture-{kind}-{}", bot.id));
    handle.cwd = Some(bot.folder.clone().into());
    handle.set_account_id(format!("from-{}", backend.canonical_name()));
    let id = handle.journal_id().unwrap();
    let store = JournalStore::new(root.0.join("agent-journals"));
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = handle.cwd.clone();
    header.model = bot.model.clone();
    header.metadata = handle.metadata.clone();
    header
        .metadata
        .insert("catalogNativeId".into(), handle.native_id.clone());
    store.create_new(&header).unwrap();
    message(
        &store,
        &id,
        1,
        ConversationMessage::user(format!("{kind}-{}", bot.id)),
    );
    message(
        &store,
        &id,
        2,
        ConversationMessage::assistant("original answer"),
    );
    handle
}

struct Move {
    pair: Pair,
    original: RoomRecord,
    attachment: RoomFile,
    bots: Vec<BotRecord>,
    request: Value,
}

impl Move {
    async fn new(cut: &str) -> Self {
        let roots = [Scratch::new(), Scratch::new()];
        profile(&roots[0], "from");
        profile(&roots[1], "to");
        let mut pair = seven_member_profiles(roots).await;
        let (_, attachment) = attachment_for(&pair, "Alpha").await;
        let win = &pair.win;
        let mut bots = vec![];
        for name in MOVING {
            let id = &win.ids[name];
            let mut bot = win.control.bot_by_id(id).unwrap();
            let (provider, model) = if name == "Beta" {
                (ProviderCliKind::Antigravity, "gemini-4-neon")
            } else {
                (ProviderCliKind::ClaudeCode, "claude-opus-5-5")
            };
            bot.backend = Some(BackendId::ProviderCli(provider));
            bot.model = Some(model.into());
            bot.managed_folder = Some(true);
            bot.all_paired = Some(false);
            bot.reach = vec!["to".into()];
            bot.host_mcp = Some(vec![]);
            let folder = Path::new(&bot.folder);
            fs::write(folder.join("MEMORY.md"), format!("memory-{id}")).unwrap();
            fs::write(folder.join("SOUL.md"), format!("identity-{id}")).unwrap();
            let home = seed_chat(&pair.roots[0], &bot, "home");
            bot.sessions = vec![home.native_id.clone()];
            bot.home = Some(home.native_id.clone());
            bot.home_handle = Some(home.clone());
            if name == "Alpha" {
                let room = seed_chat(&pair.roots[0], &bot, "room").native_id;
                bot.sessions.push(room.clone());
                bot.room_chats = vec![room.clone()];
                win.control.rooms().change(&win.room, |r| {
                    r.threads.insert(id.clone(), room);
                });
            }
            win.control.bots().change(id, |b| *b = bot.clone()).unwrap();
            let mut item = ItemRecord {
                id: format!("task-{id}"),
                bot: id.clone(),
                title: format!("original-{id}"),
                session: home.native_id,
                status: "needs_you".into(),
                question: Some(ItemQuestion {
                    text: "Which color?".into(),
                    options: vec!["Blue".into(), "Green".into()],
                    ..Default::default()
                }),
                ..Default::default()
            };
            let report = format!("report-{id}");
            crate::agentctl::journal::attachments::AttachmentStore::new(Some(
                pair.roots[0].0.join("agent-attachments"),
            ))
            .put_report(&report, &report, "fixture", None)
            .unwrap();
            item.event("2026-01-01T00:00:00Z", "bot", "worker", Some("summary"))
                .report = Some(report);
            item.event(
                "2026-01-01T00:00:00Z",
                "owner",
                "commented",
                Some("history"),
            );
            item.event("2026-01-01T00:01:00Z", "bot", "asked", Some("Which color?"));
            let mut items = win.control.items();
            let added = items.add(item).unwrap();
            items
                .change(&added.id, |row| {
                    let asked = row.question.take().unwrap().id;
                    let event =
                        row.event("2026-01-01T00:02:00Z", "owner", "answered", Some("Green"));
                    event.question = Some(asked);
                    event.request = Some(format!("past-request-{id}"));
                    row.status = "done".into();
                    row.closed = Some(crate::clock::wall_ms() as f64);
                })
                .unwrap()
                .unwrap();
            bots.push(bot);
        }
        let resident = &pair.mac.ids["Resident"];
        let resident_folder = pair.mac.control.bot_by_id(resident).unwrap().folder;
        fs::write(Path::new(&resident_folder).join("MEMORY.md"), "resident").unwrap();
        let original = win.record();
        let mapping: BTreeMap<_, _> = original.members.iter().map(|id| (id, id)).collect();
        let request = json!({"action":"roomTransfer","step":"preview","target":"to","id":original.id,
            "leader":win.ids["Alpha"],"mapping":mapping,"moveBots":MOVING.map(|n|&win.ids[n]),
            "paused":[win.ids["Idle"]],"roles":{},"release":[],"projects":{}});
        pair.mac.room = original.id.clone();
        pair.reopen_source(cut).await;
        Self {
            pair,
            original,
            attachment,
            bots,
            request,
        }
    }

    async fn confirm(&self) -> Value {
        let reply = self
            .pair
            .win
            .control
            .room_transfer(self.request.clone())
            .await
            .unwrap();
        let preview = &reply["roomTransfer"];
        assert_eq!(preview["blockers"], json!([]), "{preview}");
        let rows = preview["conversations"].as_array().unwrap();
        assert_eq!(rows.len(), 5);
        for bot in &self.bots {
            let row = rows.iter().find(|row| row["bot"] == bot.id).unwrap();
            let chats = row["chats"].as_array().unwrap();
            assert_eq!(chats.len(), bot.sessions.len());
            assert_eq!(chats.iter().filter(|c| c["kind"] == "home").count(), 1);
            assert_eq!(
                chats.iter().filter(|c| c["kind"] == "room").count(),
                bot.room_chats.len()
            );
        }
        self.assert_owner(false);
        let mut commit = self.request.clone();
        commit["step"] = json!("commit");
        commit["token"] = preview["token"].clone();
        assert!(commit["token"].as_str().is_some_and(|id| !id.is_empty()));
        commit
    }

    async fn reopen(&mut self) {
        self.pair.reopen_target().await;
        self.pair.reopen_source("").await;
    }

    fn assert_owner(&self, moved: bool) {
        let (owner, other) = if moved {
            (&self.pair.mac, &self.pair.win)
        } else {
            (&self.pair.win, &self.pair.mac)
        };
        let room = owner.record();
        assert_eq!(room.id, self.original.id);
        assert_eq!(room.members, self.original.members);
        assert_eq!(room.seen, self.original.seen);
        assert_eq!(room.messages, self.original.messages);
        assert_eq!(room.reply_mode, self.original.reply_mode);
        assert!(other.control.rooms().find(&room.id).is_none());
        let root = owner.control.rooms().files().unwrap();
        assert_eq!(
            fs::read(self.attachment.at(&root).unwrap()).unwrap(),
            b"attachment"
        );
        for source in &self.bots {
            let id = &source.id;
            assert!(other.control.bots().find(id).is_none());
            let bot = owner.control.bot_by_id(id).unwrap();
            assert_eq!(bot.paused, source.paused);
            if moved {
                assert_ne!(bot.home, source.home);
                let original = source.home_handle.as_ref().unwrap().journal_id().unwrap();
                let logical = crate::sha256_hex(format!("{id}:{original}").as_bytes());
                let local = bot.home_handle.as_ref().unwrap().journal_id().unwrap();
                let header = JournalStore::new(self.pair.roots[1].0.join("agent-journals"))
                    .header(&local)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    header.metadata[crate::agent::journal::ownership::LOGICAL_CHAT],
                    logical
                );
            } else {
                assert_eq!(bot.home, source.home);
            }
            assert_eq!(bot.backend, source.backend);
            assert_eq!(bot.model, source.model);
            assert!(bot.workers.is_empty());
            assert_eq!(bot.sessions.len(), source.sessions.len());
            if let Some(room_chat) = room.threads.get(id) {
                assert_ne!(Some(room_chat), bot.home.as_ref());
                assert!(bot.room_chat(room_chat).is_some());
            }
            let dir = Path::new(&bot.folder);
            assert_eq!(
                fs::read_to_string(dir.join("MEMORY.md")).unwrap(),
                format!("memory-{id}")
            );
            assert_eq!(
                fs::read_to_string(dir.join("SOUL.md")).unwrap(),
                format!("identity-{id}")
            );
            let items = owner.control.items();
            let item = items.find(id, "#1").unwrap().unwrap();
            assert_eq!(item.title, format!("original-{id}"));
            assert_eq!(Some(&item.session), bot.home.as_ref());
            assert!(item.work.is_none() && item.question.is_none());
            let report = format!("report-{id}");
            assert!(
                item.events
                    .iter()
                    .any(|e| e.report.as_ref() == Some(&report))
            );
            let bytes = self.pair.roots[usize::from(moved)]
                .0
                .join("agent-attachments")
                .join(crate::sha256_hex(report.as_bytes()));
            assert_eq!(fs::read_to_string(bytes).unwrap(), report);
            let answers = item
                .events
                .iter()
                .filter(|e| e.kind == "answered")
                .collect::<Vec<_>>();
            assert_eq!(answers.len(), 1);
            assert_eq!(answers[0].text.as_deref(), Some("Green"));
            assert!(
                items
                    .first_mail(bot.home.as_deref().unwrap())
                    .unwrap()
                    .is_none()
            );
            if moved {
                assert_eq!(bot.reach, ["from"]);
                assert_eq!(bot.host_mcp, Some(Vec::new()));
                assert!(answers[0].request.is_none());
                assert_eq!(bot.items_seen, items.latest_event(id));
            }
        }
        assert_eq!(room.threads.len(), self.original.threads.len());
        let local = &self.pair.win.ids["Local"];
        let resident = &self.pair.mac.ids["Resident"];
        assert!(self.pair.win.control.bots().find(local).is_some());
        assert!(self.pair.mac.control.bots().find(local).is_none());
        assert!(self.pair.win.control.bots().find(resident).is_none());
        let dir = self.pair.mac.control.bot_by_id(resident).unwrap().folder;
        assert_eq!(
            fs::read_to_string(Path::new(&dir).join("MEMORY.md")).unwrap(),
            "resident"
        );
    }

    fn assert_archived(&self) {
        assert_eq!(
            Rooms::export_archived(&self.pair.roots[0].0.join("rooms.json"), &self.original.id)
                .unwrap(),
            self.original
        );
        let root = self.pair.win.control.rooms().files().unwrap();
        assert_eq!(
            fs::read(self.attachment.at(&root).unwrap()).unwrap(),
            b"attachment"
        );
        let store = JournalStore::new(self.pair.roots[0].0.join("agent-journals"));
        for bot in &self.bots {
            let source = self
                .pair
                .win
                .control
                .items()
                .committed_get(&format!("task-{}", bot.id))
                .unwrap();
            assert_eq!(source.title, format!("original-{}", bot.id));
            let events = crate::agentctl::journal::items::ownership::committed_events(
                &self.pair.win.control.items(),
                &source.id,
            );
            assert_eq!(events.last().unwrap().text.as_deref(), Some("Green"));
            let home = bot.home_handle.as_ref().unwrap().journal_id().unwrap();
            assert_eq!(store.load(&home).unwrap().messages.len(), 2);
            for thread in &bot.room_chats {
                let handle = ResumeHandle::new(bot.backend.unwrap(), thread.clone());
                let room = handle.journal_id().unwrap();
                assert_ne!(room, home);
                let history = store.load(&room).unwrap();
                assert_eq!(history.messages.len(), 2);
                assert!(
                    json!(history.messages)
                        .to_string()
                        .contains(&format!("room-{}", bot.id))
                );
            }
            assert_eq!(
                fs::read_to_string(Path::new(&bot.folder).join("MEMORY.md")).unwrap(),
                format!("memory-{}", bot.id)
            );
        }
    }
}

#[tokio::test]
async fn ownership_preflight_and_activation_skip_only_a_former_member() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    let source = &pair.win.control;
    source.rooms().change(&pair.win.room, |room| {
        room.members.push("former".into());
    });
    pair.mac.follows("to", "from", &pair.win).await;
    let preview = source.room_transfer(fixture.request.clone()).await.unwrap();
    let preview = &preview["roomTransfer"];
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    let mut commit = fixture.request.clone();
    commit["step"] = json!("commit");
    commit["token"] = preview["token"].clone();
    let moved = source.room_transfer(commit).await.unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    fixture.assert_owner(true);
}

#[tokio::test]
async fn same_ids_continue_after_restart_with_the_source_offline() {
    let mut fixture = Move::new("").await;
    let commit = fixture.confirm().await;
    let source = &fixture.pair.win.control;
    let (first, second) = tokio::join!(
        source.room_transfer(commit.clone()),
        source.room_transfer(commit.clone())
    );
    assert!(first.is_err() || second.is_err());
    let result = first.or(second).unwrap();
    assert_eq!(
        result["roomTransfer"]["phase"], "moved",
        "{}",
        result["roomTransfer"]
    );
    fixture.reopen().await;
    fixture.assert_owner(true);
    fixture.assert_archived();
    let pair = &fixture.pair;
    pair.mac.goes_offline("from");
    let source = pair.link.lock().unwrap().remove("from").unwrap();
    let ctl = &pair.mac.control;
    let journals = JournalStore::new(pair.roots[1].0.join("agent-journals"));
    for original in &fixture.bots {
        let id = &original.id;
        let target = ctl.bot_by_id(id).unwrap();
        let home = target.home.as_deref().unwrap();
        let handle = ctl.saved_native_bot_handle(id, home).unwrap();
        assert_eq!(handle.backend, original.backend.unwrap());
        let account = format!("to-{}", handle.backend.canonical_name());
        assert_eq!(handle.account_id(), Some(account.as_str()));
        let journal = handle.journal_id().unwrap();
        let history = journals.load(&journal).unwrap();
        assert_eq!(history.messages.len(), 2);
        assert!(
            json!(history.messages)
                .to_string()
                .contains(&format!("home-{id}"))
        );
        assert!(history.mail.is_empty());
        if original.paused {
            continue;
        }
        // Stand in for the provider only, using the handle returned by the host.
        message(
            &journals,
            &journal,
            history.last_seq + 1,
            ConversationMessage::user("next question"),
        );
        message(
            &journals,
            &journal,
            history.last_seq + 2,
            ConversationMessage::assistant("next answer"),
        );
        let mut items = ctl.items();
        let item = items.find(id, "#1").unwrap().unwrap().id.clone();
        items
            .change(&item, |row| {
                row.event(
                    "2026-01-02T00:00:00Z",
                    "owner",
                    "commented",
                    Some("next note"),
                );
            })
            .unwrap()
            .unwrap();
    }
    pair.mac.update(json!({"replyMode":"mentions"})).await;
    pair.mac.post("@Local check when connected").await;
    let local = &pair.win.ids["Local"];
    assert!(pair.mac.record().open_turns(Some(local)).next().is_some());
    assert_eq!(pair.mac.asked_last(), ["Local"]);
    pair.link.lock().unwrap().insert("from", source);
    pair.mac.follows("to", "from", &pair.win).await;
    pair.mac
        .until("retained bot received one request", |team| {
            team.record().threads.contains_key(local)
        })
        .await;
    let thread = pair.mac.record().threads[local].clone();
    assert_eq!(pair.win.mailed(&tab_id(&thread)).len(), 1);
    pair.mac.follows("to", "from", &pair.win).await;
    assert_eq!(pair.win.mailed(&tab_id(&thread)).len(), 1);
    let after = pair.mac.record();
    fixture.reopen().await;
    let pair = &fixture.pair;
    let retry = pair.win.control.room_transfer(commit).await.unwrap();
    assert_eq!(retry["roomTransfer"]["phase"], "moved");
    assert!(pair.win.control.rooms().find(&after.id).is_none());
    // A reload recomputes transient offline/restored flags, not persisted turns.
    assert_eq!(json!(pair.mac.record().messages), json!(after.messages));
    for original in &fixture.bots {
        let id = &original.id;
        let bot = pair.mac.control.bot_by_id(id).unwrap();
        assert_ne!(bot.home, original.home);
        assert_eq!(bot.paused, original.paused);
        let handle = pair
            .mac
            .control
            .saved_native_bot_handle(id, bot.home.as_deref().unwrap())
            .unwrap();
        let history = journals.load(&handle.journal_id().unwrap()).unwrap();
        let text = json!(history.messages).to_string();
        assert_eq!(text.matches("original answer").count(), 1);
        assert_eq!(
            text.matches("next answer").count(),
            usize::from(!original.paused)
        );
        let items = pair.mac.control.items();
        let item = items.find(id, "#1").unwrap().unwrap();
        let count = |s: &str| {
            item.events
                .iter()
                .filter(|e| e.text.as_deref() == Some(s))
                .count()
        };
        assert_eq!(count("history"), 1);
        assert_eq!(count("next note"), usize::from(!original.paused));
        assert!(item.work.is_none());
    }
    fixture.assert_archived();
}

#[tokio::test]
async fn lost_request_or_reply_recovers_one_owner_after_reopening_both_profiles() {
    for (cut, step, moved) in [
        ("request", "abort", false),
        ("request", "resume", true),
        ("answer", "abort", true),
        ("answer", "resume", true),
    ] {
        let mut fixture = Move::new(cut).await;
        let mut request = fixture.confirm().await;
        let result = fixture
            .pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(result["roomTransfer"]["phase"], "pending");
        fixture.assert_archived();
        for bot in &fixture.bots {
            assert!(fixture.pair.win.control.bot_by_id(&bot.id).is_err());
            assert_eq!(
                fixture.pair.mac.control.bot_by_id(&bot.id).is_ok(),
                cut == "answer"
            );
        }
        fixture.reopen().await;
        let status = fixture
            .pair
            .win
            .control
            .room_transfer(json!({"step":"status"}))
            .await
            .unwrap();
        assert_eq!(status["roomTransfers"][0]["sealed"], true);
        request["step"] = json!(step);
        for _ in 0..2 {
            let result = fixture
                .pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(
                result["roomTransfer"]["phase"],
                if moved { "moved" } else { "aborted" }
            );
            fixture.assert_owner(moved);
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn receiver_write_failures_preserve_all_five_histories_and_allow_retry_or_cancel() {
    for (point, step) in [
        ("snapshot", "preview"),
        ("plan", "preview"),
        ("board", "preview"),
        ("staged", "preview"),
        ("installing", "resume"),
        ("files", "abort"),
        ("origin", "resume"),
        ("publishing", "abort"),
        ("moved", "abort"),
        ("aborted", "abort"),
    ] {
        let cancelling = point == "aborted";
        let mut fixture = Move::new(if cancelling { "request" } else { "" }).await;
        let mut request = fixture.confirm().await;
        if cancelling {
            let pending = fixture
                .pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(pending["roomTransfer"]["phase"], "pending");
            fixture.assert_archived();
            request["step"] = json!("abort");
        }
        *fixture.pair.mac.control.transfers.fail_sync.lock().unwrap() = Some(point);
        let reply = fixture
            .pair
            .win
            .control
            .room_transfer(request.clone())
            .await;
        assert!(
            fixture
                .pair
                .mac
                .control
                .transfers
                .fail_sync
                .lock()
                .unwrap()
                .is_none(),
            "{point}"
        );
        if step == "preview" {
            assert!(reply.is_err(), "{point}");
            fixture.assert_owner(false);
            fixture.reopen().await;
            request = fixture.confirm().await;
        } else {
            assert_eq!(
                reply.unwrap()["roomTransfer"]["phase"],
                "pending",
                "{point}"
            );
            fixture.assert_archived();
            fixture.reopen().await;
            request["step"] = json!(step);
        }
        let moved = step != "abort" || point == "moved";
        for _ in 0..2 {
            let reply = fixture
                .pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(
                reply["roomTransfer"]["phase"],
                if moved { "moved" } else { "aborted" },
                "{point}"
            );
            fixture.assert_owner(moved);
        }
    }
}

#[tokio::test]
async fn frozen_board_keeps_original_times_and_only_the_selected_item_wakes() {
    use crate::agentctl::journal::items::ItemWait;
    let mut fixture = Move::new("").await;
    let bot = fixture.bots[0].clone();
    let snooze = "2098-06-01T09:00:00Z";
    let deadline = "2099-07-02T12:00:00Z";
    let mut originals = Vec::new();
    for name in ["ordinary", "later", "waiting"] {
        let mut item = ItemRecord {
            bot: bot.id.clone(),
            session: bot.home.clone().unwrap(),
            id: format!("fixture-{name}"),
            title: name.into(),
            status: if name == "waiting" {
                "waiting"
            } else {
                "planned"
            }
            .into(),
            ..Default::default()
        };
        let at = "2026-01-02T00:00:00Z";
        item.event(at, "bot", "made", None);
        if name == "later" {
            item.snoozed_until = Some(snooze.into());
            item.event(at, "owner", "snoozed", Some(snooze));
        }
        if name == "waiting" {
            item.wait = Some(ItemWait {
                text: "scheduled review".into(),
                until: Some(deadline.into()),
                at: Some(at.into()),
            });
        }
        originals.push(fixture.pair.win.control.items().add(item).unwrap());
    }
    let request = fixture.confirm().await;
    let result = fixture
        .pair
        .win
        .control
        .room_transfer(request)
        .await
        .unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "moved");
    fixture.reopen().await;
    let ctl = &fixture.pair.mac.control;
    let row = |key| ctl.items().find(&bot.id, key).unwrap().unwrap().clone();
    let ordinary = row("#2");
    let later = row("#3");
    let waiting = row("#4");
    for item in [&ordinary, &later, &waiting] {
        assert!(item.snoozed(ctl.now()));
        assert!(item.work.is_none() && item.mail.is_empty());
    }
    assert!(
        later
            .events
            .iter()
            .any(|e| e.kind == "snoozed" && e.text.as_deref() == Some(snooze))
    );
    // Use the ordinary owner edit. No status change, answer or assignment.
    ctl.bots_command(json!({"action":"item","id":ordinary.id,"snoozeUntil":null}))
        .await
        .unwrap();
    fixture.reopen().await;
    let ctl = &fixture.pair.mac.control;
    let items = ctl.items();
    let awake = items.get(&ordinary.id).unwrap();
    assert_eq!(awake.status, ordinary.status);
    assert!(awake.snoozed_until.is_none() && awake.work.is_none() && awake.mail.is_empty());
    assert!(items.first_mail(&awake.session).unwrap().is_none());
    assert_eq!(items.get(&later.id), Some(&later));
    assert_eq!(items.get(&waiting.id), Some(&waiting));
    drop(items);
    // A freeze must never overwrite the sealed source used to recover the
    // original snooze and wait deadline, even after edits on the new owner.
    let source = fixture.pair.win.control.items();
    for original in originals {
        let sealed = source.committed_get(&original.id).unwrap();
        assert_eq!(sealed.snoozed_until, original.snoozed_until);
        assert_eq!(sealed.wait, original.wait);
    }
}

#[tokio::test]
async fn board_attachment_errors_name_each_bot_before_sealing_or_staging() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    let root = &pair.roots[0].0;
    let dir = root.join("agent-attachments");
    let missing = |name: &str| {
        let report = format!("report-{}", pair.win.ids[name]);
        dir.join(crate::sha256_hex(report.as_bytes()))
    };
    let preview = || async {
        let result = pair
            .win
            .control
            .room_transfer(fixture.request.clone())
            .await
            .unwrap();
        let report = &result["roomTransfer"];
        assert_eq!(report["token"], "");
        assert_eq!(pair.win.record().members, fixture.original.members);
        assert!(
            pair.mac
                .control
                .rooms()
                .find(&fixture.original.id)
                .is_none()
        );
        for host in &pair.roots {
            assert!(!host.0.join("bot-ownership.json").exists());
        }
        report["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|line| line.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for name in ["Alpha", "Idle"] {
        fs::rename(missing(name), root.join(format!("held-{name}"))).unwrap();
    }
    let issues = preview().await;
    for name in ["Alpha", "Idle"] {
        assert!(
            issues.contains(&format!("{name}: a board attachment is missing")),
            "{issues}"
        );
        fs::rename(root.join(format!("held-{name}")), missing(name)).unwrap();
    }
    fixture.assert_owner(false);
    let store = crate::agentctl::journal::attachments::AttachmentStore::new(Some(dir));
    for name in ["Alpha", "Beta", "Gamma", "Idle"] {
        let report = format!("report-{}", pair.win.ids[name]);
        let data = format!("{name}{}", "x".repeat(8 * 1024 * 1024));
        store.put_report(&data, &report, "fixture", None).unwrap();
    }
    let issues = preview().await;
    assert!(
        issues.contains("combined board attachments exceed 32 MiB"),
        "{issues}"
    );
    for name in MOVING {
        assert!(issues.contains(name), "{issues}");
    }
    fixture.assert_owner(false);
}

impl Move {
    async fn interrupt_at(&self, point: &'static str) -> Value {
        let request = self.confirm().await;
        let ctl = if point == "parked" {
            &self.pair.win.control
        } else {
            &self.pair.mac.control
        };
        *ctl.transfers.interrupt.lock().unwrap() = Some(point);
        let result = self
            .pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(result["roomTransfer"]["phase"], "pending");
        assert!(ctl.transfers.interrupt.lock().unwrap().is_none());
        request
    }
}

#[tokio::test]
async fn interrupted_move_before_seal_never_publishes_stale_source() {
    let mut fixture = Move::new("").await;
    let mut request = fixture.interrupt_at("parked").await;
    fixture.reopen().await;
    let bot = fixture.bots[0].clone();
    let home = bot.home_handle.as_ref().unwrap().journal_id().unwrap();
    let journals = JournalStore::new(fixture.pair.roots[0].0.join("agent-journals"));
    message(&journals, &home, 3, ConversationMessage::user("new turn"));
    let file = Path::new(&bot.folder).join("MEMORY.md");
    fs::write(&file, "new memory").unwrap();
    fixture.reopen().await;
    // Change pause after the last paired feed, before the next request.
    fixture
        .pair
        .win
        .control
        .bots()
        .change(&bot.id, |b| b.paused = true)
        .unwrap();
    request["step"] = json!("resume");
    let pair = &fixture.pair;
    let response = pair.win.control.room_transfer(request.clone()).await;
    assert!(
        response
            .unwrap_err()
            .message()
            .contains("Restore the source")
    );
    request["step"] = json!("abort");
    let answer = pair.win.control.room_transfer(request).await.unwrap();
    assert_eq!(answer["roomTransfer"]["phase"], "aborted");
    assert_eq!(pair.win.record().messages, fixture.original.messages);
    assert!(
        pair.mac
            .control
            .rooms()
            .find(&fixture.original.id)
            .is_none()
    );
    for b in &fixture.bots {
        assert!(pair.mac.control.bot_by_id(&b.id).is_err());
        assert_eq!(
            pair.win.control.bot_by_id(&b.id).unwrap().paused,
            b.paused || b.id == bot.id
        );
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "new memory");
    assert!(
        json!(journals.load(&home).unwrap().messages)
            .to_string()
            .contains("new turn")
    );
}

#[tokio::test]
async fn interrupted_move_before_registration_keeps_installed_folders_through_sweep() {
    let mut fixture = Move::new("").await;
    let mut request = fixture.interrupt_at("published").await;
    fixture.reopen().await;
    request["step"] = json!("resume");
    // Sweep while Reserved, then also between Active and bots.json.
    for _ in 0..2 {
        let pair = &fixture.pair;
        assert!(pair.mac.control.sweep_bot_folders().await);
        assert!(pair.win.control.sweep_bot_folders().await);
        for root in &pair.roots {
            assert!(!root.0.join("recovered-bots").exists());
        }
        pair.mac.control.bots().fail_writes = true;
        let answer = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        assert_eq!(answer["roomTransfer"]["phase"], "pending");
        fixture.reopen().await;
        fixture.assert_archived();
    }
    let result = fixture
        .pair
        .win
        .control
        .room_transfer(request)
        .await
        .unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "moved");
    fixture.reopen().await;
    fixture.assert_owner(true);
    fixture.assert_archived();
}

#[tokio::test]
async fn interrupted_move_after_registration_keeps_new_target_edits() {
    for step in ["resume", "abort"] {
        let mut fixture = Move::new("").await;
        let mut request = fixture.interrupt_at("registered").await;
        let id = fixture.bots[1].id.clone();
        let edited = fixture
            .pair
            .mac
            .control
            .bots()
            .change(&id, |b| {
                b.paused = true;
                b.stale_days = Some(17.);
            })
            .unwrap();
        fixture.reopen().await;
        request["step"] = json!(step);
        for _ in 0..2 {
            let result = fixture
                .pair
                .win
                .control
                .room_transfer(request.clone())
                .await
                .unwrap();
            assert_eq!(result["roomTransfer"]["phase"], "moved");
            fixture.reopen().await;
            assert_eq!(fixture.pair.mac.control.bot_by_id(&id).unwrap(), edited);
            assert!(fixture.pair.win.control.bot_by_id(&id).is_err());
            assert!(
                fixture
                    .pair
                    .mac
                    .control
                    .bot_by_id(&fixture.pair.win.ids["Idle"])
                    .unwrap()
                    .paused
            );
            assert!(
                fixture
                    .pair
                    .win
                    .control
                    .rooms()
                    .find(&fixture.original.id)
                    .is_none()
            );
            assert_eq!(fixture.pair.mac.record().members, fixture.original.members);
            fixture.assert_archived();
        }
    }
}

#[tokio::test]
async fn interrupted_move_during_restore_keeps_parked_folders() {
    let mut fixture = Move::new("request").await;
    let mut request = fixture.confirm().await;
    let source = &fixture.pair.win.control;
    let result = source.room_transfer(request.clone()).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "pending");
    request["step"] = json!("abort");
    source.bots().fail_writes = true;
    let result = source.room_transfer(request.clone()).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "pending");
    fixture.reopen().await;
    let source = &fixture.pair.win.control;
    assert!(source.sweep_bot_folders().await);
    fixture.assert_archived();
    let result = source.room_transfer(request).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "aborted");
    fixture.assert_owner(false);
}

async fn retry_after_removal(count: usize) {
    let mut fixture = Move::new("").await;
    let mut request = fixture.interrupt_at("registered").await;
    fixture.reopen().await;
    for bot in &fixture.bots[..count] {
        fixture
            .pair
            .mac
            .control
            .bots()
            .remove(&bot.id)
            .unwrap()
            .unwrap();
    }
    for step in ["resume", "abort"] {
        fixture.reopen().await;
        request["step"] = json!(step);
        let pair = &fixture.pair;
        let result = pair
            .win
            .control
            .room_transfer(request.clone())
            .await
            .unwrap();
        for (i, bot) in fixture.bots.iter().enumerate() {
            assert!(pair.win.control.bot_by_id(&bot.id).is_err());
            assert_eq!(pair.mac.control.bot_by_id(&bot.id).is_ok(), i >= count);
        }
        assert_eq!(result["roomTransfer"]["phase"], "moved");
        fixture.assert_archived();
    }
}

#[tokio::test]
async fn interrupted_move_after_partial_removal() {
    retry_after_removal(1).await;
}

#[tokio::test]
async fn interrupted_move_after_full_removal() {
    retry_after_removal(MOVING.len()).await;
}

async fn conflicting_restore(count: usize) {
    let mut fixture = Move::new("request").await;
    let mut request = fixture.confirm().await;
    let pair = &fixture.pair;
    let source = &pair.win.control;
    let result = source.room_transfer(request.clone()).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "pending");
    let state = source
        .bots_command(
            json!({"action":"roomCreate","name":if count == 1 {"Team"} else {"Other"},
        "bots":[pair.win.ids["Local"],pair.mac.ids["Resident"]]}),
        )
        .await
        .unwrap();
    let conflict = state["rooms"][0]["id"].as_str().unwrap();
    request["step"] = json!("abort");
    let result = source.room_transfer(request.clone()).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "pending", "{result}");
    let warning = result["roomTransfer"]["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains(if count == 1 {
            "name already exists"
        } else {
            "joined another group"
        }),
        "{warning}"
    );
    fixture.reopen().await;
    let source = &fixture.pair.win.control;
    assert!(source.sweep_bot_folders().await);
    fixture.assert_archived();
    for bot in &fixture.bots {
        assert!(
            source
                .bots_command(json!({"action":"deletePreview","id":bot.id}))
                .await
                .is_err()
        );
        assert!(fixture.pair.mac.control.bot_by_id(&bot.id).is_err());
    }
    source
        .bots_command(json!({"action":"roomDelete","id":conflict}))
        .await
        .unwrap();

    // After both journals are restored, lose the final outgoing receipt.
    *source.transfers.interrupt.lock().unwrap() = Some("restored");
    let result = source.room_transfer(request.clone()).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "pending");
    assert!(source.transfers.interrupt.lock().unwrap().is_none());
    fixture.reopen().await;
    fixture.assert_owner(false);
    let source = &fixture.pair.win.control;
    for bot in &fixture.bots[..count] {
        let preview = source
            .bots_command(json!({"action":"deletePreview","id":bot.id}))
            .await
            .unwrap();
        source
            .bots_command(json!({"action":"delete","id":bot.id,"expected":preview}))
            .await
            .unwrap();
        assert!(source.bot_by_id(&bot.id).is_err());
    }
    fixture.pair.win.update(json!({"name":"Edited"})).await;
    let edited = fixture.pair.win.record();
    for _ in 0..2 {
        fixture.reopen().await;
        let source = &fixture.pair.win.control;
        let result = source.room_transfer(request.clone()).await.unwrap();
        assert_eq!(
            result["roomTransfer"]["phase"], "aborted",
            "{}",
            result["roomTransfer"]
        );
        assert_eq!(fixture.pair.win.record(), edited);
        assert!(fixture.pair.mac.control.rooms().find(&edited.id).is_none());
        for (i, bot) in fixture.bots.iter().enumerate() {
            assert_eq!(source.bot_by_id(&bot.id).is_ok(), i >= count);
            assert_eq!(edited.members.contains(&bot.id), i >= count);
            assert!(fixture.pair.mac.control.bot_by_id(&bot.id).is_err());
        }
    }
}

#[tokio::test]
async fn conflicting_restore_same_name_then_partial_removal() {
    conflicting_restore(1).await;
}

#[tokio::test]
async fn conflicting_restore_new_membership_then_full_removal() {
    conflicting_restore(MOVING.len()).await;
}

#[tokio::test]
async fn transfer_1415_preserves_monthly_journal() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    let bot = &fixture.bots[0];
    let rel = "memory/journal/2026-12.md";
    let path = Path::new(&bot.folder).join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = "작업 완료\r\n".as_bytes();
    fs::write(path, bytes).unwrap();
    let moved = pair
        .win
        .control
        .room_transfer(fixture.confirm().await)
        .await
        .unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    let target = pair.mac.control.bot_by_id(&bot.id).unwrap();
    assert_eq!(
        fs::read(Path::new(&target.folder).join(rel)).unwrap(),
        bytes
    );
}

#[tokio::test]
async fn transfer_1415_moves_group_chat_without_home() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    let source = &pair.win.control;
    let id = &pair.win.ids["Alpha"];
    source
        .bots()
        .change(id, |bot| {
            bot.home = None;
            bot.home_handle = None;
        })
        .unwrap();
    let preview = source.room_transfer(fixture.request.clone()).await.unwrap();
    let preview = &preview["roomTransfer"];
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    let row = preview["conversations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["bot"] == *id)
        .unwrap();
    assert_eq!(row["homeReason"], "notSet");
    let mut commit = fixture.request.clone();
    commit["step"] = json!("commit");
    commit["token"] = preview["token"].clone();
    let moved = source.room_transfer(commit).await.unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    let target = pair.mac.control.bot_by_id(id).unwrap();
    assert!(target.home.is_none() && target.home_handle.is_none());
    assert_eq!(target.room_chats.len(), 1);
    assert_eq!(target.sessions.len(), 2);
}

#[tokio::test]
async fn transfer_1415_blocks_missing_or_corrupt_recorded_home() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    let journal = fixture.bots[0]
        .home_handle
        .as_ref()
        .unwrap()
        .journal_id()
        .unwrap();
    let path = JournalStore::new(pair.roots[0].0.join("agent-journals"))
        .path_for(&journal)
        .unwrap();
    fs::remove_file(&path).unwrap();
    for corrupt in [false, true] {
        if corrupt {
            fs::write(&path, b"broken\n").unwrap();
        }
        let answer = pair
            .win
            .control
            .room_transfer(fixture.request.clone())
            .await
            .unwrap();
        let preview = &answer["roomTransfer"];
        assert!(!preview["blockers"].as_array().unwrap().is_empty());
        assert!(preview["token"].as_str().unwrap_or_default().is_empty());
    }
}

#[tokio::test]
async fn transfer_1430_warns_and_limits_explicit_and_all_mcp_scopes() {
    let fixture = Move::new("").await;
    let pair = &fixture.pair;
    for (root, names) in pair
        .roots
        .iter()
        .zip([["shared", "missing"], ["shared", "extra"]])
    {
        let dir = root.0.join(".momo");
        fs::create_dir_all(&dir).unwrap();
        let servers = json!({
            (names[0]): {"command":"fixture"},
            (names[1]): {"command":"fixture"},
            "unsigned": {"url":"https://unsigned.example/mcp","type":"http","oauth":{}}
        });
        fs::write(
            dir.join("mcp.json"),
            json!({"mcpServers":servers}).to_string(),
        )
        .unwrap();
    }
    let source = &pair.win.control;
    let alpha = &pair.win.ids["Alpha"];
    let beta = &pair.win.ids["Beta"];
    source
        .bots()
        .change(alpha, |bot| {
            bot.host_mcp = Some(vec!["shared".into(), "missing".into(), "unsigned".into()])
        })
        .unwrap();
    source
        .bots()
        .change(beta, |bot| bot.host_mcp = None)
        .unwrap();
    let answer = source.room_transfer(fixture.request.clone()).await.unwrap();
    let preview = &answer["roomTransfer"];
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    for (bot, server) in [
        ("Alpha", "missing"),
        ("Alpha", "unsigned"),
        ("Beta", "missing"),
    ] {
        assert!(
            preview["warnings"].as_array().unwrap().iter().any(|w| w
                .as_str()
                .is_some_and(|s| s.contains(bot) && s.contains(server))),
            "{preview}"
        );
    }
    let mut commit = fixture.request;
    commit["step"] = json!("commit");
    commit["token"] = preview["token"].clone();
    let moved = source.room_transfer(commit).await.unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    for id in [alpha, beta] {
        assert_eq!(
            pair.mac.control.bot_by_id(id).unwrap().host_mcp,
            Some(vec!["shared".into()])
        );
    }
}

fn held_worker(fixture: &Move, status: &str) -> String {
    let source = &fixture.pair.win.control;
    let bot = &fixture.bots[0];
    let id = format!("task-{}", bot.id);
    source
        .items()
        .change(&id, |row| {
            row.status = status.into();
            if row.is_open() {
                row.closed = None;
            }
            let work = json!({
                "generation":7, "requestedBy":bot.home, "device":"mini", "acceptedTab":"worker-tab",
                "session":"private-session", "effectKey":"private-effect", "revoked":status=="canceled"
            });
            row.work = Some(serde_json::from_value(work).unwrap());
        })
        .unwrap()
        .unwrap();
    id
}

fn paired_state(fixture: &Move, summaries: Value) {
    let team = &fixture.pair.win;
    let mut state = world(&team.chats);
    state["devices"] = json!([{"id":"mini","name":"Mini","state":"online"}]);
    state["summaries"] = json!({"mini":summaries});
    crate::ports::apply_state(
        team.control.host.port(),
        team.version.fetch_add(1, Ordering::Relaxed),
        &state.to_string(),
    )
    .unwrap();
}

#[tokio::test]
async fn transfer_1430_identifies_busy_worker_without_private_history() {
    let fixture = Move::new("").await;
    held_worker(&fixture, "done");
    paired_state(
        &fixture,
        json!([{"tabId":"worker-tab","sessionPath":"private-session","status":"running"}]),
    );
    let answer = fixture
        .pair
        .win
        .control
        .room_transfer(fixture.request.clone())
        .await
        .unwrap();
    let preview = &answer["roomTransfer"];
    assert_eq!(preview["token"], "");
    let error = preview["blockers"].to_string();
    for word in ["Alpha", "#1", "generation 7", "mini", "worker"] {
        assert!(error.contains(word), "{error}");
    }
    assert!(
        !error.contains("private-") && !error.contains("original-"),
        "{error}"
    );
}

#[tokio::test]
async fn transfer_1430_repairs_remote_holds_with_confirmed_absence() {
    for status in ["done", "waiting", "canceled"] {
        let fixture = Move::new("").await;
        let id = held_worker(&fixture, status);
        let source = &fixture.pair.win.control;
        let blocked = source.room_transfer(fixture.request.clone()).await.unwrap();
        assert_eq!(blocked["roomTransfer"]["token"], "");
        paired_state(&fixture, json!([]));
        let answer = source.room_transfer(fixture.request.clone()).await.unwrap();
        assert_eq!(
            answer["roomTransfer"]["blockers"],
            json!([]),
            "{status} {}",
            answer["roomTransfer"]
        );
        assert!(
            source
                .items()
                .get(&id)
                .unwrap()
                .work
                .as_ref()
                .unwrap()
                .released
        );
        let mut commit = fixture.request;
        commit["step"] = json!("commit");
        commit["token"] = answer["roomTransfer"]["token"].clone();
        let moved = source.room_transfer(commit).await.unwrap();
        assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    }
}

#[tokio::test]
async fn transfer_1430_remote_close_releases_only_the_matching_worker() {
    let fixture = Move::new("").await;
    let id = held_worker(&fixture, "working");
    paired_state(&fixture, json!([]));
    let source = &fixture.pair.win.control;
    for (tab, expected) in [("wrong", false), ("worker-tab", true)] {
        let session =
            serde_json::from_value(json!({"device":"mini","path":"private-session"})).unwrap();
        if let Some(job) = source.released(tab, Some(&session)) {
            job.await.unwrap();
        }
        assert_eq!(
            source
                .items()
                .get(&id)
                .unwrap()
                .work
                .as_ref()
                .unwrap()
                .released,
            expected
        );
    }
}

#[tokio::test]
async fn transfer_1430_names_unreadable_home_without_disclosing_its_body_or_handle() {
    let fixture = Move::new("").await;
    let bot = &fixture.bots[0];
    let journal = bot.home_handle.as_ref().unwrap().journal_id().unwrap();
    let path = JournalStore::new(fixture.pair.roots[0].0.join("agent-journals"))
        .path_for(&journal)
        .unwrap();
    fs::write(path, "private-body\n").unwrap();
    let reply = fixture
        .pair
        .win
        .control
        .room_transfer(fixture.request.clone())
        .await
        .unwrap();
    let preview = &reply["roomTransfer"];
    let error = preview["blockers"].to_string();
    assert_eq!(preview["token"], "");
    assert!(
        error.contains("Alpha") && error.contains("Home session") && error.contains("journal"),
        "{error}"
    );
    for secret in ["private-body", &journal, bot.home.as_deref().unwrap()] {
        assert!(!preview.to_string().contains(secret));
    }
}

#[tokio::test]
async fn transfer_1430_sweep_preserves_paused_remote_assignment() {
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    let id = held_worker(&fixture, "waiting");
    source
        .items()
        .change(&id, |row| {
            row.wait = Some(ItemWait {
                text: "일시정지".into(),
                ..Default::default()
            });
        })
        .unwrap()
        .unwrap();
    let paused = source.items().committed_get(&id).unwrap();
    let idle = json!([{"tabId":"worker-tab","sessionPath":"private-session","status":"ready"}]);
    for summaries in [idle.clone(), json!([])] {
        paired_state(&fixture, summaries);
        source.recover_released_workers().unwrap();
        let after = source.items().committed_get(&id).unwrap();
        assert_eq!(after.work, paused.work);
        assert_eq!(after.wait, paused.wait);
    }

    // A close observed before the host drops the session needs both signals.
    paired_state(&fixture, idle);
    let session =
        serde_json::from_value(json!({"device":"mini","path":"private-session"})).unwrap();
    if let Some(job) = source.released("worker-tab", Some(&session)) {
        job.await.unwrap();
    }
    source.recover_released_workers().unwrap();
    assert_eq!(source.items().committed_get(&id).unwrap().work, paused.work);
    paired_state(&fixture, json!([]));
    source.recover_released_workers().unwrap();
    assert!(
        source
            .items()
            .committed_get(&id)
            .unwrap()
            .work
            .unwrap()
            .released
    );
}

#[tokio::test]
async fn transfer_1430_sweep_waits_for_idle_and_keeps_reservations() {
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    let id = held_worker(&fixture, "waiting");
    let moving = [fixture.bots[0].id.clone()].into();
    let released = || {
        source
            .items()
            .get(&id)
            .unwrap()
            .work
            .as_ref()
            .unwrap()
            .released
    };
    for host in [
        json!([{"tabId":"another-tab","sessionPath":"private-session","status":"running"}]),
        json!([{"tabId":"worker-tab","sessionPath":"another-session","status":"running"}]),
        json!([{"sessionPath":"private-session","status":"ready","ask":"approval"}]),
        json!([{"sessionPath":"private-session","status":"ready","settling":true}]),
    ] {
        paired_state(&fixture, host);
        source.recover_released_workers().unwrap();
        source.reconcile_remote_workers(None, Some(&moving));
        assert!(!released());
    }
    paired_state(
        &fixture,
        json!([{"sessionPath":"private-session","status":"ready"}]),
    );
    source.recover_released_workers().unwrap();
    assert!(!released());
    source.reconcile_remote_workers(None, Some(&moving));
    assert!(released());
    source
        .items()
        .change(&id, |row| {
            let work = row.work.as_mut().unwrap();
            work.released = false;
            work.revoked = false;
            work.session = None;
        })
        .unwrap()
        .unwrap();
    paired_state(&fixture, json!([]));
    source.recover_released_workers().unwrap();
    source.reconcile_remote_workers(None, Some(&moving));
    assert!(!released());
}

fn stale_assignment(fixture: &Move, status: &str, remote: bool, reserved: bool) -> String {
    let id = held_worker(fixture, status);
    let source = &fixture.pair.win.control;
    source
        .items()
        .change(&id, |row| {
            row.touched = 1.0;
            if !row.is_open() {
                row.closed = Some(1.0);
            }
            if status == "planned" {
                row.snoozed_until = Some("2098-06-01T09:00:00Z".into());
            }
            let work = row.work.as_mut().unwrap();
            if !remote {
                work.device = None;
            }
            if reserved {
                work.session = None;
            }
            if remote || reserved {
                work.effect_key = PAIRED_EFFECT.into();
                work.accepted_tab = Some(format!("item-{PAIRED_EFFECT}"));
            }
        })
        .unwrap()
        .unwrap();
    id
}

async fn check_repaired_move(fixture: &Move, id: &str) {
    let source = &fixture.pair.win.control;
    let before = source.items().committed_get(id).unwrap();
    let answer = source.room_transfer(fixture.request.clone()).await.unwrap();
    let preview = &answer["roomTransfer"];
    assert_eq!(preview["blockers"], json!([]), "{preview}");
    let mut commit = fixture.request.clone();
    commit["step"] = json!("commit");
    commit["token"] = preview["token"].clone();
    let mut expected = before;
    let work = expected.work.as_mut().unwrap();
    work.released = true;
    work.revoked = true;
    assert_eq!(source.items().committed_get(id).unwrap(), expected);
    let result = source.room_transfer(commit).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "moved", "{result}");
    let target = fixture.pair.mac.control.items().committed_get(id).unwrap();
    assert_eq!(target.title, expected.title);
    assert!(target.work.is_none());
}

#[tokio::test]
async fn transfer_1449_archived_local_hold_is_repaired_without_losing_history() {
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    let id = stale_assignment(&fixture, "done", false, false);
    assert!(!source.items().get(&id).unwrap().visible_at(source.now()));
    check_repaired_move(&fixture, &id).await;
    fixture.assert_archived();
}

#[tokio::test]
async fn transfer_1449_missing_local_worker_releases_waiting_item() {
    let fixture = Move::new("").await;
    let id = stale_assignment(&fixture, "waiting", false, false);
    check_repaired_move(&fixture, &id).await;
}

#[tokio::test]
async fn transfer_1449_abandoned_reservations_release_snoozed_items() {
    for remote in [false, true] {
        let fixture = Move::new("").await;
        let id = stale_assignment(&fixture, "planned", remote, true);
        if remote {
            let source = &fixture.pair.win.control;
            let blocked = source.room_transfer(fixture.request.clone()).await.unwrap();
            assert_eq!(blocked["roomTransfer"]["token"], "");
            paired_state(&fixture, json!([]));
        }
        check_repaired_move(&fixture, &id).await;
    }
}

fn requested_rollback(fixture: &Move) -> bool {
    fixture
        .pair
        .win
        .asked
        .lock()
        .unwrap()
        .iter()
        .any(|(method, args)| {
            method == "peerRequestOverride" && args["method"] == "host.item.worktree"
        })
}

#[tokio::test]
async fn transfer_1449_canceled_submitted_worker_never_requests_rollback() {
    use crate::agentctl::service::types::ItemOpen;
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    let id = stale_assignment(&fixture, "waiting", true, false);
    let tab = format!("item-{PAIRED_EFFECT}");
    let fingerprint = "f".repeat(64);
    for step in [
        PeerStep::Accept {
            effect: ItemOpen {
                item: id.clone(),
                generation: 7,
                effect_key: PAIRED_EFFECT.into(),
            },
            backend: BackendId::Omp,
        },
        PeerStep::Open { session: None },
        PeerStep::Bind {
            session: "private-session".into(),
        },
        PeerStep::First {
            session: "private-session".into(),
            fingerprint: fingerprint.clone(),
        },
        PeerStep::Confirm { fingerprint },
    ] {
        fixture
            .pair
            .mac
            .control
            .peer_receipt("from", &tab, step)
            .unwrap();
    }
    source
        .owner_item(&json!({"id":id,"status":"canceled"}), false)
        .await
        .unwrap();
    let work = source.items().committed_get(&id).unwrap().work.unwrap();
    assert!(work.revoked && !work.rollback_pending && !work.released);
    paired_state(&fixture, json!([]));
    check_repaired_move(&fixture, &id).await;
    assert!(!requested_rollback(&fixture));
}

#[tokio::test]
async fn transfer_1449_host_confirms_absence_before_accept() {
    for cut in ["", "legacy-missing"] {
        let fixture = Move::new(cut).await;
        let source = &fixture.pair.win.control;
        let id = stale_assignment(&fixture, "waiting", true, true);
        source
            .items()
            .change(&id, |row| row.work.as_mut().unwrap().accepted_tab = None)
            .unwrap()
            .unwrap();
        source
            .owner_item(&json!({"id":id,"status":"canceled"}), false)
            .await
            .unwrap();
        assert!(
            !source
                .items()
                .committed_get(&id)
                .unwrap()
                .work
                .unwrap()
                .released
        );
        paired_state(&fixture, json!([]));
        check_repaired_move(&fixture, &id).await;
        assert!(requested_rollback(&fixture));
    }
}

#[tokio::test]
async fn transfer_1449_empty_summaries_cannot_confirm_a_paired_rollback() {
    for (cut, status, reserved) in [
        ("rollback-blocked", "waiting", true),
        ("rollback-kept", "canceled", false),
        ("legacy-missing", "waiting", true),
    ] {
        let fixture = Move::new(cut).await;
        let source = &fixture.pair.win.control;
        let id = stale_assignment(&fixture, status, true, reserved);
        if !reserved {
            source
                .items()
                .change(&id, |row| {
                    row.work.as_mut().unwrap().rollback_pending = true
                })
                .unwrap()
                .unwrap();
        }
        let before = source.items().committed_get(&id).unwrap();
        paired_state(&fixture, json!([]));
        source.recover_released_workers().unwrap();
        assert_eq!(source.items().committed_get(&id).unwrap(), before);
        let blocked = source.room_transfer(fixture.request.clone()).await.unwrap();
        assert_eq!(blocked["roomTransfer"]["token"], "", "{blocked}");
        assert_eq!(source.items().committed_get(&id).unwrap(), before);
        assert!(requested_rollback(&fixture));
    }
}

#[tokio::test]
async fn transfer_1449_active_assignments_and_opens_still_block() {
    let fixture = Move::new("").await;
    let team = &fixture.pair.win;
    let source = &team.control;
    for remote in [false, true] {
        for reserved in [false, true] {
            let id = stale_assignment(&fixture, "done", remote, reserved);
            let before = source.items().committed_get(&id).unwrap();
            let accepted = format!("item-{PAIRED_EFFECT}");
            let worker = tab(
                if reserved { &accepted } else { "restored" },
                json!({
                    "sessionPath":"private-session","status":"running","busy":true,"agentWorker":true
                }),
            );
            if remote {
                paired_state(&fixture, json!([worker]));
            } else {
                let mut state = world(&team.chats);
                state["tabs"].as_array_mut().unwrap().push(worker);
                crate::ports::apply_state(
                    team.control.host.port(),
                    team.version.fetch_add(1, Ordering::Relaxed),
                    &state.to_string(),
                )
                .unwrap();
            }
            let answer = source.room_transfer(fixture.request.clone()).await.unwrap();
            assert_eq!(answer["roomTransfer"]["token"], "", "{answer}");
            assert_eq!(source.items().committed_get(&id).unwrap(), before);
        }
    }
    let id = stale_assignment(&fixture, "planned", false, true);
    source
        .items()
        .change(&id, |item| item.work.as_mut().unwrap().accepted_tab = None)
        .unwrap();
    source
        .mem()
        .item_opens
        .insert(id.clone(), crate::agentctl::service::util::Flight::new());
    let blocked = source.room_transfer(fixture.request.clone()).await.unwrap();
    assert_eq!(blocked["roomTransfer"]["token"], "");
    assert!(
        !source
            .items()
            .committed_get(&id)
            .unwrap()
            .work
            .unwrap()
            .released
    );
    source.mem().item_opens.remove(&id);
    check_repaired_move(&fixture, &id).await;
}

#[tokio::test]
async fn transfer_1449_bot_sweep_repairs_historical_receipts_on_both_hosts() {
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    paired_state(&fixture, json!([]));
    for remote in [false, true] {
        for (status, reserved) in [
            ("planned", true),
            ("done", false),
            ("canceled", false),
            ("waiting", false),
        ] {
            let id = stale_assignment(&fixture, status, remote, reserved);
            source.bots_tick().await;
            let work = source.items().committed_get(&id).unwrap().work.unwrap();
            assert!(
                work.revoked && work.released,
                "{status} {remote} {reserved}"
            );
        }
    }
}

#[tokio::test]
async fn transfer_1449_exit_rechecks_retry_and_persists_before_preview() {
    let fixture = Move::new("").await;
    let team = &fixture.pair.win;
    let source = &team.control;
    let id = stale_assignment(&fixture, "waiting", false, false);
    let before = source.items().committed_get(&id).unwrap();
    let mut state = world(&team.chats);
    state["tabs"].as_array_mut().unwrap().push(tab(
        "new-tab",
        json!({
            "formerIds":["worker-tab"],"status":"exited","scheduledRetry":{"at":1,"attempt":1}
        }),
    ));
    for retry in [true, false] {
        if !retry {
            state["tabs"].as_array_mut().unwrap().last_mut().unwrap()["scheduledRetry"] =
                Value::Null;
            source.items().set_fail_writes(true).unwrap();
        }
        crate::ports::apply_state(
            source.host.port(),
            team.version.fetch_add(1, Ordering::Relaxed),
            &state.to_string(),
        )
        .unwrap();
        let blocked = source.room_transfer(fixture.request.clone()).await.unwrap();
        assert_eq!(blocked["roomTransfer"]["token"], "");
        assert_eq!(source.items().committed_get(&id).unwrap(), before);
    }
    source.items().set_fail_writes(false).unwrap();
    check_repaired_move(&fixture, &id).await;
}

#[tokio::test]
async fn transfer_1449_exit_confirmation_cannot_release_a_new_generation() {
    let root = Scratch::new();
    let slot = Arc::new(Mutex::new(None::<AgentControl>));
    let callback = slot.clone();
    let (control, _) = rig_files(
        world(&Chats::default()),
        Caps::default(),
        &kept_files(&root),
        bots_main(Mails::default(), move |method, _| {
            if method == "exited" {
                let ctl = callback.lock().unwrap().take().unwrap();
                ctl.items()
                    .change("task", |item| {
                        let work = item.work.as_mut().unwrap();
                        work.generation += 1;
                        work.effect_key = "next".into();
                        work.session = None;
                        work.accepted_tab = None;
                    })
                    .unwrap()
                    .unwrap();
            }
            None
        }),
    );
    *slot.lock().unwrap() = Some(control.clone());
    control
        .items()
        .add(ItemRecord {
            id: "task".into(),
            bot: "bot".into(),
            session: "home".into(),
            status: "waiting".into(),
            work: Some(
                serde_json::from_value(json!({
                    "generation":1, "effectKey":"old", "requestedBy":"home",
                    "session":"old-session", "acceptedTab":"old-tab"
                }))
                .unwrap(),
            ),
            ..Default::default()
        })
        .unwrap();
    control.reconcile_worker_exits(None).await;
    let work = control.items().committed_get("task").unwrap().work.unwrap();
    assert_eq!(work.generation, 2);
    assert!(work.authorized());
    control.host.port().close();
}

#[tokio::test]
async fn transfer_1449_close_reconciles_before_the_next_bot_pass() {
    let fixture = Move::new("").await;
    let source = &fixture.pair.win.control;
    paired_state(&fixture, json!([]));
    // Hold the background pass so only the owner close can repair these rows.
    source.mem().bot_ticking = true;
    for (remote, reserved, status) in [
        (false, false, "done"),
        (false, true, "done"),
        (true, false, "canceled"),
        (true, true, "canceled"),
    ] {
        let id = stale_assignment(&fixture, "waiting", remote, reserved);
        source
            .owner_item(&json!({"id":id,"status":status}), false)
            .await
            .unwrap();
        let item = source.items().committed_get(&id).unwrap();
        assert_eq!(item.status, status);
        let work = item.work.unwrap();
        assert!(
            work.released && work.revoked,
            "{remote} {reserved} {status}"
        );
    }
    source.mem().bot_ticking = false;
}

impl Move {
    async fn agent_move(&self, input: Value) -> Result<Value, String> {
        let caller =
            serde_json::from_value(tab("main0001", json!({"sessionPath":"/s/boss.jsonl"})))
                .unwrap();
        let args = serde_json::from_value(input).unwrap();
        let output = self
            .pair
            .win
            .control
            .room_tool(&caller, args)
            .await
            .map_err(|e| e.message())?;
        Ok(serde_json::from_str(&output).unwrap())
    }

    async fn offer_move(&self, worker: bool) -> Value {
        let team = &self.pair.win;
        let mut state = world(&team.chats);
        state["fullEnabled"] = json!(true);
        if worker {
            state["tabs"].as_array_mut().unwrap().push(tab("live-worker",json!({
                "status":"running","busy":true,"agentWorker":true,"sessionPath":"original-worker","webEdits":"clean"
            })));
        }
        crate::ports::apply_state(
            team.control.host.port(),
            team.version.fetch_add(1, Ordering::Relaxed),
            &state.to_string(),
        )
        .unwrap();
        let preview = self
            .agent_move(json!({"action":"preview","room":self.original.id,
            "target":"to","moveBots":self.request["moveBots"],"leader":self.request["leader"]}))
            .await
            .unwrap();
        assert_eq!(preview["blockers"], json!([]), "{preview}");
        assert_eq!(preview["moving"].as_array().unwrap().len(), 5);
        assert_eq!(preview["remoteMembers"].as_array().unwrap().len(), 2);
        assert_eq!(
            preview["workers"].as_array().unwrap().len(),
            usize::from(worker)
        );
        assert!(!preview.to_string().contains("original-worker"));
        assert!(!preview.to_string().contains("original answer"));
        let token = &preview["token"];
        let apply = json!({"action":"apply","room":self.original.id,"token":token});
        let requested = self.agent_move(apply.clone()).await.unwrap();
        assert_eq!(requested["phase"], "awaitingOwner");
        assert!(self.agent_move(apply).await.is_err());
        if !worker {
            self.assert_owner(false);
        }
        let control = &self.pair.win.control;
        assert!(
            control
                .room_transfer(json!({"step":"approve","token":token}))
                .await
                .is_err()
        );
        let response = control
            .room_transfer(json!({"step":"approval"}))
            .await
            .unwrap();
        let approval = &response["roomApproval"];
        assert_eq!(approval["ready"], true, "{approval}");
        assert_ne!(approval["token"], *token);
        json!({"step":"approve","token":approval["token"]})
    }
}

#[tokio::test]
async fn transfer_1448_only_native_owner_can_consume_the_exact_offer_once() {
    let fixture = Move::new("").await;
    let ctl = &fixture.pair.win.control;
    let request = fixture.offer_move(false).await;
    ctl.room_transfer(json!({"step":"deny","token":request["token"]}))
        .await
        .unwrap();
    assert!(ctl.room_transfer(request).await.is_err());
    fixture.assert_owner(false);
    let request = fixture.offer_move(false).await;
    let moved = ctl.room_transfer(request.clone()).await.unwrap();
    assert_eq!(moved["roomTransfer"]["phase"], "moved", "{moved}");
    assert!(ctl.room_transfer(request).await.is_err());
    fixture.assert_owner(true);
}

#[tokio::test]
async fn transfer_1448_a_changed_snapshot_invalidates_approval() {
    let fixture = Move::new("").await;
    let request = fixture.offer_move(false).await;
    let ctl = &fixture.pair.win.control;
    let file = Path::new(&fixture.bots[0].folder).join("MEMORY.md");
    fs::write(&file, "updated after preview").unwrap();
    assert!(ctl.room_transfer(request).await.is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "updated after preview");
    assert!(ctl.rooms().find(&fixture.original.id).is_some());
}

#[tokio::test]
async fn transfer_1448_moves_a_live_assignment_and_wakes_only_its_new_home() {
    let fixture = Move::new("active-worker").await;
    let source = &fixture.pair.win.control;
    let target = &fixture.pair.mac.control;
    source.mem().bot_ticking = true;
    target.mem().bot_ticking = true;
    let bot = &fixture.bots[0];
    let item = format!("task-{}", bot.id);
    source
        .items()
        .change(&item, |i| {
            i.closed = None;
            i.status = "working".into();
            i.work = Some(
                serde_json::from_value(json!({
                    "generation":7,"requestedBy":bot.home,"acceptedTab":"live-worker",
                    "session":"original-worker","effectKey":"local-active"
                }))
                .unwrap(),
            );
        })
        .unwrap()
        .unwrap();
    let request = fixture.offer_move(true).await;
    assert_eq!(source.items().get(&item).unwrap().status, "working");
    let result = source.room_transfer(request).await.unwrap();
    assert_eq!(result["roomTransfer"]["phase"], "moved", "{result}");
    let home = target.bot_by_id(&bot.id).unwrap().home.unwrap();
    let items = target.items();
    let row = items.get(&item).unwrap();
    assert!(row.work.is_none() && row.snoozed_until.is_none());
    assert_eq!(row.status, "working");
    assert!(
        row.links
            .iter()
            .any(|link| link.target == "original-worker" && link.device.as_deref() == Some("from"))
    );
    assert!(items.mail_wakes_session(&home).unwrap());
    drop(items);
    assert!(source.items().get(&item).is_none());
    assert_eq!(
        source.items().committed_get(&item).unwrap().status,
        "waiting"
    );
    source.mem().bot_ticking = false;
    target.mem().bot_ticking = false;
}
