//! Two changes of one session at a time: a deletion against an open by its other name (F10), a hand-over against a
//! move to another project (F11), a session handed back against the end of its earlier hand-over (F12), and a link
//! that comes back while the session is claimed (F27). Model: `formal/session-handoff` (F11, F12, F27).
use std::fs;
use std::path::Path;

use super::*;
use crate::agent::backends::direct_api::ConversationMessage;
use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore, cli_journal_id};
use crate::agent::{BackendId, ProviderCliKind};
use crate::sessions::deleted::{self, HandoffRequest, Mutation};

const ID: &str = "0f6c1d2e-aaaa-4bbb-8ccc-988000000000";
const FILE: &str = "2026-12-23T10-00-00-000Z_sess-988.jsonl";

/// What the fake stock helper saw while it moved a session: whether both ends were claimed.
static MOVES: Mutex<Vec<(bool, bool)>> = Mutex::new(Vec::new());
/// What was hidden from agents while the fake stock helper moved a session.
static HIDDEN: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

/// Stock's file operations over a temporary sessions root: a project's sessions live in the folder of its name.
fn stock_fake(method: &str, params: &Value) -> Result<Value, Fault> {
    let root = Path::new(params["sessionsRoot"].as_str().unwrap());
    let file = Path::new(params["sessionPath"].as_str().unwrap());
    let folder = || {
        root.join(
            Path::new(params["cwd"].as_str().unwrap())
                .file_name()
                .unwrap(),
        )
    };
    match method {
        "sessions.handoff_paths" => {
            Ok(json!({"blobsDir":root.join("blobs"),"sessionDir":folder()}))
        }
        "sessions.planMove" => Ok(json!(folder().join(file.file_name().unwrap()))),
        "sessions.move" => {
            let moved = folder().join(file.file_name().unwrap());
            let claimed = |path: &Path| deleted::mutating(path.to_str().unwrap(), None);
            MOVES.relock().push((claimed(file), claimed(&moved)));
            let prefs = root.with_file_name("prefs.json");
            HIDDEN
                .relock()
                .push(peer::hidden_paths(prefs.to_str().unwrap()).unwrap());
            if root.join("refuse").exists() {
                return Err(Fault::new("port_error", "refused"));
            }
            fs::create_dir_all(folder()).map_err(Fault::io)?;
            fs::rename(file, &moved).map_err(Fault::io)?;
            Ok(json!({"sessionPath":moved}))
        }
        "sessions.delete" => {
            let _ = fs::remove_file(file);
            let _ = fs::remove_dir_all(file.with_extension(""));
            Ok(Value::Null)
        }
        _ => panic!("unexpected {method}"),
    }
}

struct World {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    previous: Option<Binding>,
    frames: tokio::sync::mpsc::UnboundedReceiver<crate::wire::Frame>,
    _tx: tokio::sync::mpsc::UnboundedSender<crate::wire::Frame>,
}

impl World {
    fn new() -> Self {
        // The pool every test of this module shares; the first one installed stays.
        drop(tests::worker_delete(Path::new("/"), Value::Null));
        MOVES.relock().clear();
        HIDDEN.relock().clear();
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        for folder in ["sessions/one", "one", "two"] {
            fs::create_dir_all(profile.join(folder)).unwrap();
        }
        let (events, tx, frames) = Events::capture();
        let previous = INDEX.relock().replace(Binding {
            profile: Some(profile.clone()),
            sessions_root: Some(profile.join("sessions")),
            index: Some("mutations".into()),
            bots: Some(json!({"root":profile.join("bots"),"file":profile.join("bots.json")})),
            events: Some(events),
            stock_request: Some(stock_fake),
            ..Default::default()
        });
        Self {
            _dir: dir,
            profile,
            previous,
            frames,
            _tx: tx,
        }
    }

    fn ctx(&self, device: Option<&str>) -> IpcContext {
        IpcContext {
            caller: serde_json::from_value(json!({"key":"test","deviceId":device})).unwrap(),
            user_data: Some(self.profile.clone()),
        }
    }

    /// The session's file in project `name`.
    fn file(&self, name: &str) -> String {
        let path = self.profile.join("sessions").join(name).join(FILE);
        path.to_str().unwrap().to_owned()
    }

    fn write(&self, name: &str) -> String {
        let file = self.file(name);
        fs::create_dir_all(Path::new(&file).parent().unwrap()).unwrap();
        fs::write(&file, journal()).unwrap();
        file
    }

    async fn move_to(&self, path: &str, name: &str) -> Result<Option<Value>, Fault> {
        let cwd = self.profile.join(name);
        ipc_sessions_move(self.ctx(None), vec![json!({"sessionPath":path,"cwd":cwd})]).await
    }

    async fn peer_asks(&self, method: &str, params: Value) -> Result<Value, Fault> {
        peer::request(self.ctx(Some("mini")), method, params).await
    }

    /// The paired computer sends the whole session for project `one`.
    async fn hand_back(&self) -> Result<Value, Fault> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let part = json!({"id":ID,"rel":"session.jsonl","offset":0,"dataBase64":STANDARD.encode(journal())});
        self.peer_asks("sessions.handoff.put", part).await?;
        self.commit().await
    }

    async fn commit(&self) -> Result<Value, Fault> {
        let landing = json!({"id":ID,"fileName":FILE,"cwd":self.profile.join("one")});
        self.peer_asks("sessions.handoff.commit", landing).await
    }

    /// The next hand-over line of the log, or `None` when nothing asks within a day of the test's clock.
    async fn asked(&mut self) -> Option<Value> {
        let next = async {
            loop {
                let frame = self.frames.recv().await?;
                let event: Value = serde_json::from_slice(frame.parts().0).unwrap();
                if event["event"] == "sessions.mutationLog"
                    && event["data"]["source"] == "session-handoff"
                {
                    return Some(event["data"].clone());
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(86_400), next)
            .await
            .ok()
            .flatten()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        *INDEX.relock() = self.previous.take();
    }
}

fn journal() -> String {
    let header = json!({"type":"session","id":"sess-988","cwd":"/elsewhere","version":3});
    format!("{header}\n{{\"type\":\"message\"}}\n")
}

fn settle_moved(path: &str, to: &str) {
    deleted::begin_handoff(path, "earlier-transfer", "mini").unwrap();
    let reply = json!({"sessionPath":to});
    deleted::settle_reply(path, "earlier-transfer", HandoffRequest::Commit, &reply);
}

/// A CLI conversation's journal, promoted from the provisional id `pending`.
fn native_journal(profile: &Path, native: &str, pending: &str) -> (String, PathBuf) {
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let store = JournalStore::new(profile.join("agent-journals"));
    let id = cli_journal_id(backend, native);
    let mut header = JournalHeader::new(&id, backend);
    header.cwd = Some(profile.join("one"));
    for (key, value) in [("catalogNativeId", native), ("previousPendingId", pending)] {
        header.metadata.insert(key.into(), value.into());
    }
    store.create_new(&header).unwrap();
    let message = JournalEntry::Message {
        seq: 1,
        timestamp_ms: 1,
        message: ConversationMessage::user("Worker"),
    };
    store.append_entry(&id, &message).unwrap();
    let file = store.path_for(&id).unwrap();
    (crate::sessions::journal_ref(backend, &id), file)
}

#[tokio::test]
async fn a_conversation_is_claimed_under_its_id_and_its_journal_ref_alike() {
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "0198a1b2-4444-7000-8000-00000000f100";
    let journal = crate::sessions::journal_ref(backend, &cli_journal_id(backend, native));
    for (held, other) in [(journal.as_str(), native), (native, journal.as_str())] {
        let claim = Mutation::begin(held, None).unwrap();
        assert!(deleted::mutating(other, None), "{held} claims {other}");
        assert!(Mutation::begin(other, None).is_err());
        drop(claim);
        assert!(!deleted::mutating(held, None) && !deleted::mutating(other, None));
    }
    // A paired computer checks its own claims: its id says nothing about a session of this computer.
    let _remote = Mutation::begin(native, Some("peer")).unwrap();
    assert!(!deleted::mutating(&journal, None));
}

#[tokio::test]
async fn deleting_by_journal_ref_waits_for_whoever_holds_the_conversations_ids() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let native = "0198a1b2-4444-7000-8000-00000000f101";
    let pending = "momo-pending-0f101";
    let (journal, file) = native_journal(&world.profile, native, pending);
    let delete = || tests::worker_delete(&world.profile, json!({"sessionPath":journal}));
    for held in [native, pending] {
        let _claim = Mutation::begin(held, None).unwrap();
        let refused = delete().await.map_err(|fault| fault.code.to_string());
        assert_eq!(refused, Err("session_running".into()), "{held} is held");
        assert!(file.exists());
    }
    // The answer names what the journal proved before it went: the page that asked knows the ref alone.
    let answer = delete().await.unwrap().unwrap();
    assert_eq!(answer, json!({"sessionPaths":[native, journal, pending]}));
    assert!(!file.exists());
    assert!(!deleted::mutating(native, None) && !deleted::mutating(pending, None));
}

#[tokio::test]
async fn a_deletion_answers_every_name_to_a_paired_computer_and_by_the_native_id_too() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let native = "0198a1b2-4444-7000-8000-00000000f102";
    let (journal, file) = native_journal(&world.profile, native, "momo-pending-0f102");
    let names = json!({"sessionPaths":[native, journal, "momo-pending-0f102"]});
    let params = json!({"sessionPath":journal});
    let answer = world.peer_asks("sessions.delete", params).await.unwrap();
    assert_eq!(answer, names);
    assert!(!file.exists());

    let native = "0198a1b2-4444-7000-8000-00000000f103";
    let (journal, file) = native_journal(&world.profile, native, "");
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let payload = json!({"sessionPath":native,"backend":backend,
        "resumeHandle":crate::agent::ResumeHandle::new(backend, native)});
    let answer = tests::worker_delete(&world.profile, payload).await.unwrap();
    assert_eq!(answer, Some(json!({"sessionPaths":[native, journal]})));
    assert!(!file.exists());
}

#[tokio::test]
async fn a_session_on_its_way_to_another_computer_never_moves_to_another_project() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("one");
    deleted::begin_handoff(&path, ID, "mini").unwrap();
    let refused = world.move_to(&path, "two").await;
    let stayed = Path::new(&path).exists() && !Path::new(&world.file("two")).exists();
    deleted::clear(&path);
    assert_eq!(refused.unwrap_err().code, "session_deleted");
    assert!(stayed);
    // Claimed, though the transfer is not recorded yet.
    let claim = Mutation::begin(&path, None).unwrap();
    let refused = world.move_to(&path, "two").await;
    assert_eq!(refused.unwrap_err().code, "session_running");
    drop(claim);
    let moved = world.move_to(&path, "two").await.unwrap();
    assert_eq!(moved, Some(json!(world.file("two"))));
    assert_eq!(*MOVES.relock(), [(true, true)], "both ends are claimed");
}

/// #1022 review: a bot's rename moves its chats' files (and a failed one moves them back). One the person hid from
/// agents stays hidden the whole way, and one they did not stays visible.
#[tokio::test]
async fn a_hidden_chat_stays_hidden_when_its_bots_folder_moves_and_moves_back() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let prefs = world.profile.join("prefs.json");
    let prefs = prefs.to_str().unwrap();
    let hide =
        |paths: &[&str]| crate::prefs::set(prefs, "sidebar.agentHidden", json!(paths)).unwrap();
    let hidden = || peer::hidden_paths(prefs).unwrap();
    let cwd = |name: &str| world.profile.join(name).to_str().unwrap().to_owned();
    let ctx = world.ctx(None);
    let (one, two) = (world.write("one"), world.file("two"));

    hide(&["/s/other.jsonl", &one]);
    let moved = move_bot_session(&ctx, &one, &cwd("two")).await.unwrap();
    assert_eq!(moved, two);
    assert_eq!(hidden(), ["/s/other.jsonl", &two]);
    let back = move_bot_session(&ctx, &two, &cwd("one")).await.unwrap();
    assert_eq!(back, one);
    assert_eq!(hidden(), ["/s/other.jsonl", &one]);
    // Already hidden under the new path while the file was on its way.
    assert_eq!(
        *HIDDEN.relock(),
        [
            ["/s/other.jsonl", &one, &two],
            ["/s/other.jsonl", &two, &one]
        ]
    );

    // A move that did not happen leaves the entry as it was.
    fs::write(world.profile.join("sessions/refuse"), "").unwrap();
    assert!(move_bot_session(&ctx, &one, &cwd("two")).await.is_err());
    assert_eq!(hidden(), ["/s/other.jsonl", &one]);
    fs::remove_file(world.profile.join("sessions/refuse")).unwrap();

    // The person's own move keeps it as well, and a visible session is hidden by none of this.
    world.move_to(&one, "two").await.unwrap();
    assert_eq!(hidden(), ["/s/other.jsonl", &two]);
    hide(&["/s/other.jsonl"]);
    move_bot_session(&ctx, &two, &cwd("one")).await.unwrap();
    assert_eq!(hidden(), ["/s/other.jsonl"]);
}

/// Its ended questions still name the old path while the store refused the move: that path stays hidden with the new.
#[tokio::test]
async fn a_hidden_chats_old_path_stays_hidden_while_its_ended_questions_keep_it() {
    use crate::agentctl::journal::items::QuestionEntry;
    use crate::agentctl::{journal, service};
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let prefs = world.profile.join("prefs.json");
    let prefs = prefs.to_str().unwrap();
    let hidden = || peer::hidden_paths(prefs).unwrap();
    let (events, _tx, _frames) = Events::capture();
    let port =
        crate::ports::Port::open(&events, 77_731, service::host::HostState::default()).unwrap();
    let files = service::Files {
        bots: Some(world.profile.join("bots.json")),
        items: Some(world.profile.join("items.json")),
        ..Default::default()
    };
    let control = service::AgentControl::new(
        port.clone(),
        Default::default(),
        &files,
        Default::default(),
        journal::system_clock(),
    )
    .unwrap();
    let (one, two) = (world.write("one"), world.file("two"));
    crate::prefs::set(prefs, "sidebar.agentHidden", json!(["/s/other.jsonl", one])).unwrap();
    control.record_question(QuestionEntry {
        key: "ask:1".into(),
        source: "ask".into(),
        session: Some(one.clone()),
        outcome: "answered".into(),
        at: 1,
        ..Default::default()
    });
    let asked_in = || {
        let (rows, _) = control
            .items()
            .question_history(None, |_| false, |_| true)
            .unwrap();
        rows[0].session.clone().unwrap()
    };
    let store = rusqlite::Connection::open(world.profile.join("items.sqlite3")).unwrap();
    store
        .execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE ON question_history
             BEGIN SELECT RAISE(ABORT, 'refused'); END",
        )
        .unwrap();
    INDEX.relock().as_mut().unwrap().control_port = Some(port.id());

    // No service answers for the store: whether its rows moved cannot be told.
    world.move_to(&one, "two").await.unwrap();
    let unanswered = hidden();
    world.move_to(&two, "one").await.unwrap();
    crate::prefs::set(prefs, "sidebar.agentHidden", json!(["/s/other.jsonl", one])).unwrap();

    service::test_register(port.id(), control.clone());
    let moved = world.move_to(&one, "two").await;
    let (refused, kept_at) = (hidden(), asked_in());
    store.execute_batch("DROP TRIGGER refuse").unwrap();
    let back = world.move_to(&two, "one").await;
    let again = world.move_to(&one, "two").await;
    let (followed, moved_to) = (hidden(), asked_in());
    service::test_unregister(port.id());
    port.close();

    assert_eq!(moved.unwrap(), Some(json!(two)));
    assert_eq!(kept_at, one);
    assert_eq!(refused, ["/s/other.jsonl", &one, &two]);
    assert_eq!(unanswered, ["/s/other.jsonl", &one, &two]);
    // Once the store takes the move, the old path is let go as before.
    back.unwrap();
    again.unwrap();
    assert_eq!(moved_to, two);
    assert_eq!(followed, ["/s/other.jsonl", &two]);
}

#[tokio::test]
async fn a_session_moved_back_to_a_path_it_once_left_is_listed_again() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("two");
    let left = world.file("one");
    settle_moved(&left, "/mini/a.jsonl");
    world.move_to(&path, "one").await.unwrap();
    let hidden = deleted::has(&left, None);
    deleted::clear(&left);
    assert!(Path::new(&left).exists());
    assert!(!hidden, "the old tombstone would hide the moved session");
}

/// The tombstone of the path it once left would be back after a restart: it goes from the disk before the file comes.
#[tokio::test]
async fn a_session_moves_back_only_once_the_disk_forgot_that_it_left() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("two");
    let left = world.file("one");
    let record = world.profile.join("deleted.json");
    let previous = deleted::use_file(Some(record.clone()));
    settle_moved(&left, "/mini/a.jsonl");
    // A folder in the record's place refuses the save, as a full disk would.
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    let refused = world.move_to(&path, "one").await;
    let stayed = Path::new(&path).exists() && !Path::new(&left).exists();
    fs::remove_dir(&record).unwrap();
    let moved = world.move_to(&path, "one").await;
    let saved = fs::read_to_string(&record);
    deleted::use_file(previous);
    assert!(refused.is_err(), "the disk still says the session left");
    assert!(stayed);
    assert_eq!(moved.unwrap(), Some(json!(left)));
    assert_eq!(saved.unwrap(), "[]");
}

/// B landed the session but stopped before it recorded so. Its own person moves or deletes the file before the
/// sender hears an answer: the sender must still hear that the session went to B, or both run it.
#[tokio::test]
async fn a_landed_session_stays_the_receivers_after_it_moves_or_goes() {
    let _guard = crate::TEST_LOCK.lock().await;
    for gone in [false, true] {
        let world = World::new();
        let path = world.write("one");
        let record = json!({ID:{"from":"mini","state":{"kind":"committing","target":path,"temp":world.file("temp")}}});
        fs::write(
            world.profile.join("session-handoffs-in.json"),
            record.to_string(),
        )
        .unwrap();
        if gone {
            tests::worker_delete(&world.profile, json!({"sessionPath":path}))
                .await
                .unwrap();
        } else {
            world.move_to(&path, "two").await.unwrap();
        }
        let answer = world
            .peer_asks("sessions.handoff.abort", json!({"id":ID}))
            .await
            .unwrap();
        deleted::clear(&path);
        assert_eq!(answer, json!({"state":"moved","sessionPath":path}));
    }
}

#[tokio::test]
async fn a_session_handed_back_waits_for_the_deletion_of_the_copy_it_left() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.file("one");
    // The earlier hand-over still removes this computer's copy: its journal is gone, its companions are next.
    let claim = Mutation::begin(&path, None).unwrap();
    let refused = world.hand_back().await;
    assert_eq!(refused.unwrap_err().code, "session_running");
    assert!(!Path::new(&path).exists());
    drop(claim);
    let landed = world.hand_back().await.unwrap();
    assert_eq!(landed, json!({"sessionPath":path}));
    assert!(Path::new(&path).exists());
}

#[tokio::test]
async fn a_session_handed_back_replaces_the_copy_an_earlier_hand_over_could_not_remove() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("one");
    fs::write(&path, "stale").unwrap();
    // Never this computer's own session: only a copy whose tombstone says another computer took it.
    let own = world.hand_back().await;
    assert_eq!(own.unwrap_err().code, "session_exists");
    assert_eq!(fs::read_to_string(&path).unwrap(), "stale");
    settle_moved(&path, "/mini/a.jsonl");
    let landed = world.hand_back().await;
    deleted::clear(&path);
    assert_eq!(landed.unwrap(), json!({"sessionPath":path}));
    assert!(fs::read_to_string(&path).unwrap().contains("sess-988"));
}

/// A tombstone may outlive its session's return: the save that forgot it failed, and the app started again. The file
/// there is then the session itself, and only the transfer's own record says so. A commit that comes again for it, or
/// one of a transfer that cannot land, must leave the file alone.
#[tokio::test]
async fn a_commit_that_does_not_land_the_session_removes_no_file() {
    let _guard = crate::TEST_LOCK.lock().await;
    for (case, from, state) in [
        ("landed", "mini", Some("done")),
        ("landed, not recorded", "mini", Some("committing")),
        ("called off", "mini", Some("aborted")),
        ("another computer's", "studio", Some("staged")),
        ("unknown", "mini", None),
    ] {
        let world = World::new();
        let file = world.write("one");
        let artifact = Path::new(&file).with_extension("").join("1.txt");
        fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        fs::write(&artifact, "kept").unwrap();
        settle_moved(&file, "/mini/a.jsonl");
        if let Some(kind) = state {
            let state = match kind {
                "done" => json!({"kind":kind,"path":file}),
                "committing" => json!({"kind":kind,"target":file,"temp":world.file("temp")}),
                kind => json!({"kind":kind}),
            };
            let record = json!({ID:{"from":from,"state":state}});
            fs::write(
                world.profile.join("session-handoffs-in.json"),
                record.to_string(),
            )
            .unwrap();
        }
        let answer = world.commit().await.map_err(|fault| fault.code.to_string());
        deleted::clear(&file);
        let expected = match state {
            Some("done" | "committing") => Ok(json!({"sessionPath":file})),
            Some("aborted") => Err("handoff_aborted".to_owned()),
            _ => Err("handoff_unknown".to_owned()),
        };
        assert!(Path::new(&file).exists(), "{case}: the session went");
        assert_eq!(fs::read_to_string(&artifact).unwrap(), "kept", "{case}");
        assert_eq!(answer, expected, "{case}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_link_that_returns_while_the_session_is_claimed_still_asks_who_owns_it() {
    let _guard = crate::TEST_LOCK.lock().await;
    let mut world = World::new();
    let path = world.write("one");
    deleted::begin_handoff(&path, ID, "absent-host").unwrap();
    // The hand-over that lost its answer, or a rename, still holds the session as the link comes up.
    let claim = Mutation::begin(&path, None).unwrap();
    lifecycle::resume_handoffs("absent-host");
    tokio::task::yield_now().await;
    drop(claim);
    let asked = world.asked().await;
    deleted::clear(&path);
    assert_eq!(asked.expect("nothing asked again")["message"], "pending");
}

/// F25: a removal has the project's folder, or took it after the sender asked for it. The landing is refused before it
/// is recorded `committing`: the sender lands it later, or takes the session back.
#[tokio::test]
async fn a_session_lands_in_no_folder_a_removal_has_or_took_and_the_sender_keeps_it() {
    let _guard = crate::TEST_LOCK.lock().await;
    for again in [true, false] {
        let world = World::new();
        let removal = momo_base::disk::Removing::begin(&world.profile.join("one")).unwrap();
        let refused = world.hand_back().await;
        assert_eq!(refused.unwrap_err().code, "worktree_removing");
        let record = fs::read(world.profile.join("session-handoffs-in.json")).unwrap();
        let record: Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(record[ID]["state"], json!({"kind":"staged"}));
        assert!(!Path::new(&world.file("one")).exists());
        drop(removal);
        if again {
            // The removal kept the folder.
            world.commit().await.unwrap();
            assert!(Path::new(&world.file("one")).exists());
            continue;
        }
        fs::remove_dir(world.profile.join("one")).unwrap();
        let refused = world.commit().await;
        assert_eq!(refused.unwrap_err().code, "not_a_directory");
        assert!(!Path::new(&world.file("one")).exists());
        let answer = world
            .peer_asks("sessions.handoff.abort", json!({"id":ID}))
            .await;
        assert_eq!(answer.unwrap(), json!({"state":"aborted"}));
    }
}

/// F25: the same for a session moved to another project.
#[tokio::test]
async fn a_session_moves_to_no_folder_a_removal_has() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("one");
    let removal = momo_base::disk::Removing::begin(&world.profile.join("two")).unwrap();
    let refused = world.move_to(&path, "two").await;
    assert_eq!(refused.unwrap_err().code, "worktree_removing");
    assert!(Path::new(&path).exists() && !Path::new(&world.file("two")).exists());
    drop(removal);
    world.move_to(&path, "two").await.unwrap();
    assert!(Path::new(&world.file("two")).exists());
}

/// F25: a removal that claims the folder next finds the session that just came, though the catalog does not list it.
#[tokio::test]
async fn a_session_that_landed_or_moved_is_known_to_the_next_removal() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    // Noted as every folder is compared: on Windows without `canonicalize`'s `\\?\`, which this profile has.
    let folder = |name: &str| momo_base::fs::disk::spelled(&world.profile.join(name));
    let came = |name: &str| momo_base::disk::arrived().contains(&PathBuf::from(folder(name)));
    assert!(!came("one") && !came("two"));
    world.hand_back().await.unwrap();
    assert!(came("one") && !came("two"));
    world.move_to(&world.file("one"), "two").await.unwrap();
    assert!(came("two"));
}

/// A bot's folder move takes its chats along, though a tab holds them: the move itself stopped that tab's omp.
#[tokio::test]
async fn a_bot_chats_file_goes_where_the_plan_said() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("one");
    let cwd = world.profile.join("two");
    let cwd = cwd.to_str().unwrap();
    let planned = plan_bot_session_move(&path, cwd).await.unwrap();
    assert_eq!(planned, world.file("two"));
    assert!(Path::new(&path).exists(), "a plan moves nothing");
    // Somebody deletes or hands it over meanwhile: it stays.
    let claim = Mutation::begin(&path, None).unwrap();
    assert!(
        move_bot_session(&world.ctx(None), &path, cwd)
            .await
            .is_err()
    );
    drop(claim);
    let moved = move_bot_session(&world.ctx(None), &path, cwd).await;
    assert_eq!(moved.unwrap(), planned);
    assert!(Path::new(&planned).exists() && !Path::new(&path).exists());
}

#[tokio::test]
async fn a_session_a_paired_computer_moved_stays_pinned_here() {
    let _guard = crate::TEST_LOCK.lock().await;
    let world = World::new();
    let path = world.write("one");
    let file = world.profile.join("prefs.json");
    let file = file.to_str().unwrap();
    let pinned = json!({"pinnedSessions":[path]});
    crate::prefs::set(file, "sidebar", pinned).unwrap();
    let params = json!({"sessionPath":path,"cwd":world.profile.join("two")});
    let moved = world.peer_asks("sessions.move", params).await.unwrap();
    assert_eq!(moved, json!(world.file("two")));
    let sidebar = crate::prefs::get(file, "sidebar").unwrap().unwrap();
    assert_eq!(sidebar["pinnedSessions"], json!([moved]));
}
