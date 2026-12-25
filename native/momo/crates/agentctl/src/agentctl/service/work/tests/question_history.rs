//! The question inbox's history as a window and as a paired computer read it.

use super::*;
use crate::agentctl::journal::items::{HISTORY_PAGE, QuestionEntry};

fn ended(source: &str, session: Option<&str>, at: i64) -> QuestionEntry {
    QuestionEntry {
        key: format!("{source}:{at}"),
        source: source.into(),
        session: session.map(str::to_owned),
        title: format!("chat {at}"),
        outcome: "answered".into(),
        at,
        ..Default::default()
    }
}

fn hide(prefs: &Path, hidden: &Value) {
    std::fs::write(
        prefs,
        json!({"sidebar": {"agentHidden": hidden}}).to_string(),
    )
    .unwrap();
}

/// Ada's control, whose computer hides `hidden` from agents.
async fn hiding(root: &Scratch, hidden: &Value) -> (AgentControl, String) {
    let (host, _, bot) = ada(root, Mails::default(), |_, _| None).await;
    let prefs = root.0.join("prefs.json");
    hide(&prefs, hidden);
    let mut world = bot_world(&root.0.join("ada").to_string_lossy());
    world["prefsFile"] = json!(prefs);
    crate::ports::apply_state(host.host.port(), 2, &world.to_string()).unwrap();
    (host, bot)
}

async fn own(host: &AgentControl) -> Value {
    host.items_query(json!({"device": null, "protocol": 2, "action": "questionHistory"}))
        .await
        .unwrap()
}

async fn peer(host: &AgentControl) -> Result<Value, super::super::super::fail::Fail> {
    host.items_answer_from(&json!({"protocol": 2, "action": "questionHistory"}))
        .await
}

fn times(answer: &Value) -> Vec<i64> {
    answer["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["at"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn a_paired_computer_never_reads_a_hidden_chats_ended_questions() {
    let root = Scratch::new();
    let (host, bot) = hiding(&root, &json!(["/s/hidden.jsonl", "/s/bot-hidden.jsonl"])).await;
    host.record_question(ended("ask", Some("/s/open.jsonl"), 1));
    host.record_question(ended("ask", Some("/s/hidden.jsonl"), 2));
    host.record_question(ended("approval", Some("/s/hidden.jsonl"), 3));
    // Whether an unsaved chat is hidden cannot be told.
    host.record_question(ended("ask", None, 4));
    host.record_question(QuestionEntry {
        bot: Some(bot.clone()),
        ..ended("item", Some("/s/bot-hidden.jsonl"), 5)
    });
    host.record_question(QuestionEntry {
        bot: Some(bot.clone()),
        ..ended("item", Some("/s/bot.jsonl"), 6)
    });
    // The owner sees their own computer whole.
    let mine = own(&host).await;
    assert_eq!(times(&mine), [6, 5, 4, 3, 2, 1]);
    assert_eq!(mine["history"][0]["botName"], "Ada");
    let theirs = peer(&host).await.unwrap();
    assert_eq!(times(&theirs), [6, 1]);
    assert_eq!(theirs["next"], Value::Null);
    // One key for a question whoever reads it, so a list put together from many computers holds it once.
    assert_eq!(theirs["history"][0]["key"], mine["history"][0]["key"]);
    let owner = host.items().question_owner().unwrap();
    assert_eq!(theirs["history"][0]["key"], format!("{owner}/item:6"));
    assert!(theirs["history"][0].get("backend").is_none());

    // A chat that moved while hidden stays hidden under its new path.
    let prefs = root.0.join("prefs.json");
    hide(&prefs, &json!(["/s/moved.jsonl", "/s/bot-hidden.jsonl"]));
    host.items()
        .move_questions("/s/hidden.jsonl", "/s/moved.jsonl")
        .unwrap();
    assert_eq!(times(&peer(&host).await.unwrap()), [6, 1]);

    // What is hidden cannot be read: the paired computer gets nothing, the owner still reads their own.
    std::fs::remove_file(&prefs).unwrap();
    std::fs::create_dir(&prefs).unwrap();
    assert!(peer(&host).await.is_err());
    assert_eq!(times(&own(&host).await).len(), 6);
}

#[tokio::test]
async fn a_decided_question_names_its_bot_unless_that_bots_chat_is_hidden_from_the_reader() {
    let root = Scratch::new();
    let (host, bot) = hiding(&root, &json!([])).await;
    let home = host.bots().all()[0].home.clone().unwrap();
    let decided = |source: &str, at: i64| QuestionEntry {
        outcome: "self_decided".into(),
        ..ended(source, Some("/s/open.jsonl"), at)
    };
    // Another session's agent has no bot to name; an answered item names none either.
    host.record_question(decided("ask", 1));
    host.record_question(QuestionEntry {
        decided_by: Some(bot.clone()),
        ..decided("ask", 2)
    });
    host.record_question(QuestionEntry {
        bot: Some(bot.clone()),
        ..decided("item", 3)
    });
    host.record_question(QuestionEntry {
        bot: Some(bot),
        ..ended("item", Some("/s/open.jsonl"), 4)
    });
    let names = |answer: &Value| -> Vec<Value> {
        let rows = answer["history"].as_array().unwrap();
        rows.iter().map(|row| row["decidedBy"].clone()).collect()
    };
    let named = [Value::Null, json!("Ada"), json!("Ada"), Value::Null];
    assert_eq!(names(&own(&host).await), named);
    assert_eq!(names(&peer(&host).await.unwrap()), named);
    hide(&root.0.join("prefs.json"), &json!([home]));
    assert_eq!(names(&own(&host).await), named);
    assert!(
        names(&peer(&host).await.unwrap())
            .iter()
            .all(Value::is_null)
    );
}

#[tokio::test]
async fn a_bot_with_a_hidden_home_is_named_nowhere_in_what_a_paired_computer_reads() {
    use crate::agent::journal::{JournalHeader, JournalStore, cli_journal_id};
    use crate::agent::{BackendId, ProviderCliKind, ResumeHandle};
    let root = Scratch::new();
    let (host, bot) = hiding(&root, &json!([])).await;
    let prefs = root.0.join("prefs.json");
    let home = host.bots().all()[0].home.clone().unwrap();
    // It asked in a chat of its own that is not hidden: once decided by itself, once answered.
    for (at, outcome) in [(1, "self_decided"), (2, "answered")] {
        host.record_question(QuestionEntry {
            bot: Some(bot.clone()),
            outcome: outcome.into(),
            ..ended("item", Some("/s/open.jsonl"), at)
        });
    }
    let theirs = peer(&host).await.unwrap();
    assert_eq!(theirs["history"][0]["botName"], "Ada");
    hide(&prefs, &json!([home]));
    let theirs = peer(&host).await.unwrap();
    assert_eq!(times(&theirs), [2, 1]);
    assert!(!theirs.to_string().contains("Ada"), "{theirs}");
    assert_eq!(own(&host).await["history"][0]["botName"], "Ada");

    // A home on another backend, hidden while it still had its first name.
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let native = "0198a1b2-4444-7000-8000-00000000f1a1";
    let id = cli_journal_id(backend, native);
    let mut header = JournalHeader::new(&id, backend);
    for (key, value) in [
        ("catalogNativeId", native),
        ("previousPendingId", "momo-pending-0f1a1"),
    ] {
        header.metadata.insert(key.into(), value.into());
    }
    JournalStore::new(root.0.join("agent-journals"))
        .create_new(&header)
        .unwrap();
    host.bots().change(&bot, |bot| {
        bot.home = Some(native.into());
        bot.home_handle = Some(ResumeHandle::new(backend, native));
    });
    host.record_question(QuestionEntry {
        bot: Some(bot.clone()),
        ..ended("item", Some(native), 3)
    });
    hide(&prefs, &json!(["/s/other.jsonl"]));
    assert_eq!(times(&peer(&host).await.unwrap()), [3, 2, 1]);
    hide(&prefs, &json!(["momo-pending-0f1a1"]));
    let theirs = peer(&host).await.unwrap();
    assert_eq!(times(&theirs), [2, 1], "the home's own question stays here");
    assert!(!theirs.to_string().contains("Ada"), "{theirs}");
}

#[tokio::test]
async fn an_open_tab_the_host_counts_as_hidden_is_left_out_for_a_paired_computer() {
    let root = Scratch::new();
    let (host, _) = hiding(&root, &json!([])).await;
    host.record_question(ended("ask", Some("/s/work.jsonl"), 1));
    assert_eq!(times(&peer(&host).await.unwrap()), [1]);
    let mut world = bot_world(&root.0.join("ada").to_string_lossy());
    world["prefsFile"] = json!(root.0.join("prefs.json"));
    world["tabs"][3]["hidden"] = true.into();
    crate::ports::apply_state(host.host.port(), 3, &world.to_string()).unwrap();
    assert!(times(&peer(&host).await.unwrap()).is_empty());
    assert_eq!(times(&own(&host).await), [1]);
}

#[tokio::test]
async fn ended_questions_are_read_a_page_at_a_time_and_a_bad_cursor_is_refused() {
    let root = Scratch::new();
    let (host, _) = hiding(&root, &json!([])).await;
    let all = HISTORY_PAGE as i64 + 3;
    for at in 1..=all {
        host.record_question(ended("ask", Some("/s/open.jsonl"), at));
    }
    let first = peer(&host).await.unwrap();
    assert_eq!(first["history"].as_array().unwrap().len(), HISTORY_PAGE);
    let rest = host
        .items_answer_from(
            &json!({"protocol": 2, "action": "questionHistory", "before": first["next"]}),
        )
        .await
        .unwrap();
    assert_eq!(times(&rest), [3, 2, 1]);
    assert_eq!(rest["next"], Value::Null);
    for bad in [
        json!({"protocol": 2, "action": "questionHistory", "before": {"at": -1, "number": 1}}),
        json!({"protocol": 2, "action": "questionHistory", "before": null}),
        json!({"protocol": 2, "action": "questionHistory", "hidden": true}),
    ] {
        assert!(host.items_answer_from(&bad).await.is_err(), "{bad}");
    }
}

#[tokio::test]
async fn an_answered_access_request_is_kept_under_its_bot() {
    let root = Scratch::new();
    let (host, bot) = hiding(&root, &json!([])).await;
    let schedule = json!({
        "id": "r1", "name": "Mail", "prompt": "Read it", "cwd": "/repo", "enabled": true,
        "wakeSession": "/s/bot.jsonl", "createdAt": "2026-12-01T00:00:00.000Z",
        "frequency": {"kind": "event", "event": {"source": "slack", "account": "a", "from": []}},
    });
    let asker = json!({"person": "U1", "name": "Sam", "at": "2026-12-01T09:00:00.000Z"});
    host.record_access(&schedule, &asker, false, 1_800_000_000_000);
    let row = own(&host).await["history"][0].clone();
    assert_eq!(row["source"], "access", "{row}");
    assert_eq!((&row["bot"], &row["title"]), (&json!(bot), &json!("Sam")));
    assert_eq!(
        (&row["service"], &row["confirmed"]),
        (&json!("slack"), &json!(false))
    );
}
