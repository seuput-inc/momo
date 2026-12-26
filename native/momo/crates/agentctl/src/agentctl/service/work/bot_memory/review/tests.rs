use super::*;

fn evidence(text: &str, at: u64) -> Candidate {
    Candidate {
        text: text.into(),
        at,
    }
}

#[test]
fn cursor_restores_pending_evidence_without_saving_text_and_rejects_stale_epoch() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let bot = BotRecord {
        folder: folder.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let snapshot = Snapshot::read(folder, &bot).unwrap();
    let mut review = snapshot.before.clone();
    let mut out = vec![];
    let first = review.chats.entry("chat".into()).or_default();
    first.observe("Fact(host): sample", 1, false, &mut out);
    first.end = 24;
    first.event = 12;
    assert!(out.is_empty());
    review.save(&snapshot.path).unwrap();
    assert!(
        !fs::read_to_string(&snapshot.path)
            .unwrap()
            .contains("sample")
    );
    let mut restored = Review::load(&snapshot.path).unwrap();
    assert_eq!(review, restored);
    restored
        .chats
        .get_mut("chat")
        .unwrap()
        .observe("Fact(host): sample", 2, false, &mut out);
    assert_eq!(out.len(), 1);
    let plan = restored.plan("", out, 2, &[]);
    assert!(!snapshot.apply(folder, &plan, || true).unwrap());
    assert!(!folder.join(MEMORY_FILE).exists());
}

#[test]
fn manual_edit_mtime_and_tombstones_abort_before_installing() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path();
    let file = folder.join(MEMORY_FILE);
    let bot = BotRecord {
        folder: folder.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let row = StoredSession {
        path: "s".into(),
        id: "s".into(),
        ..Default::default()
    };
    fs::write(&file, "original\n").unwrap();
    let snapshot = Snapshot::read(folder, &bot).unwrap();
    let plan = Review::default().plan(
        "original\n",
        vec![evidence("Fact(host): sample", 2)],
        2,
        &[],
    );
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .unwrap();
    assert!(!snapshot.apply(folder, &plan, || true).unwrap());
    let snapshot = Snapshot::read(folder, &bot).unwrap();
    fs::write(&file, "new text\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(snapshot.modified.as_ref().unwrap().modified)
        .unwrap();
    assert!(!snapshot.apply(folder, &plan, || true).unwrap());
    let snapshot = Snapshot::read(folder, &bot).unwrap();
    let path = folder.join("deleted-sessions.json");
    let valid = || matches!(tombstoned(folder, &row), Ok(false));
    assert!(valid());
    fs::write(&path, r#"[{"path":"s","at":1}]"#).unwrap();
    assert!(!snapshot.apply(folder, &plan, valid).unwrap());
    fs::write(path, "[").unwrap();
    assert!(!snapshot.apply(folder, &plan, valid).unwrap());
    assert_eq!(fs::read_to_string(file).unwrap(), "new text\n");
}

#[test]
fn owner_markers_allow_korean_particles_and_keep_english_word_boundaries() {
    assert!(protected_line("Fact(x): 오너 원칙"));
    assert!(protected_line("Fact(x): 오너 원칙은 지켜라"));
    assert!(protected_line("Fact(x): 사용자 원칙입니다"));
    assert!(protected_line("Fact(x): owner principle"));
    assert!(!protected_line("Fact(x): coowner principle"));
}

#[test]
fn facts_and_preferences_with_the_same_key_accumulate_and_change_independently() {
    let mut pos = Position::default();
    let mut evidence = Vec::new();
    for at in [1, 2] {
        pos.observe("Fact(lang): Rust", at, false, &mut evidence);
        pos.observe("Prefers(lang): ko", at, false, &mut evidence);
    }
    assert_eq!(evidence.len(), 2);
    let mut review = Review::default();
    let first = review.plan("", evidence, 2, &[]);
    assert!(first.after.contains("Fact(lang): Rust"));
    assert!(first.after.contains("Prefers(lang): ko"));

    let mut update = Vec::new();
    pos.observe("Fact(lang): Go", 3, true, &mut update);
    let next = review.plan(&first.after, update, 3, &[]);
    assert!(next.after.contains("Fact(lang): Go"));
    assert!(next.after.contains("Prefers(lang): ko"));
    assert_eq!(next.archived.len(), 1);
    assert!(next.archived[0].contains("Fact(lang): Rust"));
}

#[test]
fn an_idle_review_does_not_revive_a_fact_after_its_replacement_expired() {
    let plan = Review::default().plan(
        "Owner note\n",
        vec![
            evidence("Fact(mode): team [expires=1970-01-02]", 3),
            evidence("Fact(mode): solo", 1),
            evidence("Fact(host): active", 2),
        ],
        DAY,
        &[],
    );
    assert_eq!(plan.after, "Owner note\n- 1970-01-02 Fact(host): active\n");
    assert!(plan.archived.is_empty());
}

#[test]
fn only_owned_dated_facts_can_be_retired_and_duplicate_evidence_refreshes_them() {
    let mut review = Review::default();
    let memory = "Fact(db): manual\r\n- 2026-01-01 Fact(repo): typed\r\n- 2026-01-01 Fact(mode): owner rule\r\n- 2026-01-01 Prefers(lang): en\r\n";
    for f in facts(memory) {
        if !f.text.contains("typed") {
            review.owned.insert(fingerprint(f.raw), 1);
        }
    }
    let input = [
        "Fact(db): new",
        "Fact(repo): new",
        "Fact(mode): new",
        "Prefers(lang): ko",
        "Fact(theme): dark",
    ]
    .map(|s| evidence(s, 5))
    .into();
    let first = review.plan(memory, input, 5, &[]);
    assert!(first.after.starts_with(memory));
    assert!(first.archived.is_empty());
    let second = review.plan(
        &first.after,
        vec![evidence("Fact(theme): dark", 8)],
        RETENTION + 6,
        &[],
    );
    assert_eq!(second.after, first.after);
    let old = review.plan(&second.after, vec![], RETENTION + 8, &[]);
    assert_eq!(old.after, memory);
    assert_eq!(old.archived.len(), 1);
}

#[test]
fn episode_cursor_excludes_other_bots_and_other_sessions() {
    use crate::agentctl::journal::items::{ItemRecord, Items};
    let mut items = Items::new(None).unwrap();
    for (id, bot, session) in [("1", "a", "s"), ("2", "b", "s"), ("3", "a", "other")] {
        let mut i = ItemRecord {
            id: id.into(),
            bot: bot.into(),
            session: session.into(),
            status: "done".into(),
            ..Default::default()
        };
        i.event("today", "owner", "answered", Some(id));
        i.event("today", "bot", "status", Some("done"));
        items.add(i).unwrap();
    }
    let events = items.memory_episodes("a", "s", 0).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].text.as_deref(), Some("1"));
    assert!(
        items
            .memory_episodes("a", "s", items.latest_event("a"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn native_review_seeks_past_finished_turns_and_checks_the_header() {
    use crate::agent::{
        BackendId, ResumeHandle,
        backends::direct_api::ConversationMessage,
        journal::{
            JournalEntry, JournalHeader, JournalStore, TurnCheckpoint, TurnCheckpointOutcome,
        },
        types::ProviderCliKind,
    };
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path();
    let handle = ResumeHandle::new(BackendId::ProviderCli(ProviderCliKind::Antigravity), "home");
    let id = handle.journal_id().unwrap();
    let mut row = StoredSession {
        cwd: profile.to_string_lossy().into_owned(),
        native_handle: Some(handle.clone()),
        ..Default::default()
    };
    let store = JournalStore::new(profile.join("agent-journals"));
    let mut header = JournalHeader::new(&id, handle.backend);
    header.cwd = Some(profile.into());
    store.create_new(&header).unwrap();
    let append = |seq, text: &str| {
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq,
                    timestamp_ms: seq,
                    message: ConversationMessage::user(text),
                },
            )
            .unwrap();
    };
    let finish = |seq, outcome| {
        store
            .append_entry(
                &id,
                &JournalEntry::Checkpoint {
                    seq,
                    timestamp_ms: seq,
                    message_count: 1,
                    total_usage: Default::default(),
                    turn: Some(TurnCheckpoint::Finished {
                        outcome,
                        recovered: false,
                    }),
                },
            )
            .unwrap();
    };
    append(1, "Confirmed: Fact(site): one");
    finish(2, TurnCheckpointOutcome::Completed);
    append(3, "Confirmed: Fact(site): failed");
    finish(4, TurnCheckpointOutcome::Error);
    append(5, "Confirmed: Fact(site): two");
    let mut pos = Position::default();
    let mut out = vec![];
    pos.native(profile, &row, &mut out).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].text, "Fact(site): one");
    let saved = serde_json::to_vec(&pos).unwrap();
    finish(6, TurnCheckpointOutcome::Completed);
    let mut pos: Position = serde_json::from_slice(&saved).unwrap();
    pos.native(profile, &row, &mut out).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[1].text, "Fact(site): two");
    row.cwd.push_str("-other");
    assert!(pos.native(profile, &row, &mut out).is_err());
}
