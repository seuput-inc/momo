use super::*;
use crate::agent::{DirectApiProvider, ProviderCliKind};

fn owner(session: &str) -> Owner {
    Owner {
        tab: session.into(),
        session: session.into(),
        bot: None,
        parents: vec![],
        parent_bot: None,
    }
}

fn days() -> Days {
    let noon = local_instant(2026, 12, 15, 12, 0).unwrap() as u64 * 1000;
    Days::new(noon).unwrap()
}

#[test]
fn family_sums_all_five_backends_once_even_when_the_worker_files_are_gone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bot-usage.json");
    let days = days();
    let mut book = Book::default();
    for (index, backend) in [
        BackendId::Omp,
        BackendId::ProviderCli(ProviderCliKind::ClaudeCode),
        BackendId::ProviderCli(ProviderCliKind::Codex),
        BackendId::ProviderCli(ProviderCliKind::Antigravity),
        BackendId::DirectApi(DirectApiProvider::OpenAi),
    ]
    .into_iter()
    .enumerate()
    {
        let session = index.to_string();
        let usage = if backend == BackendId::Omp {
            Event::message(&json!({
                "role":"assistant",
                "usage":{"input":20,"cacheRead":60,"cacheWrite":20,"output":5,
                    "totalTokens":105,"cost":{"total":0.25}}
            }))
        } else {
            let input = if crate::agent::message_usage::input_includes_cache(backend) {
                80
            } else {
                20
            };
            Event::usage(&json!({
                "backend":backend,
                "event":{"type":"usage","usage":{"inputTokens":input,"cacheReadTokens":60,
                    "cacheWriteTokens":20,"outputTokens":5}}
            }))
        }
        .unwrap();
        let mut record = |event, at| {
            book.observe(
                owner(&session),
                event,
                Days::new(at).unwrap(),
                "bot".into(),
                index > 0,
            )
        };
        record(Event::Start, days.today - 200);
        record(usage, days.today);
        if index == 1 {
            record(
                Event::usage(&json!({"backend":backend,"event":{"usage":{"costUsd":0.5}}}))
                    .unwrap(),
                days.today + 100,
            );
        }
        record(Event::End, days.today + 300);
    }
    book.save(&file);
    let mut book = Book::load(&file);
    let rows = book.bots.get_mut("bot").unwrap();
    // A dashboard reindex covering a live turn may not charge it twice.
    merge(
        rows,
        vec![Sample {
            session: "0".into(),
            at: days.today,
            tokens: 105,
            ..Default::default()
        }],
        days,
        &HashSet::new(),
    );
    assert_eq!(
        summary(rows, days, days.today),
        json!({
            "cost":0.75,"workerCost":0.5,"tokens":525,"workerTokens":420,
            "costKnown":true,"costPartial":true,
            "workerCostKnown":true,"workerCostPartial":true,
            "chatCostKnown":true,"chatCostPartial":false,
            "durationMs":1500,"workers":4,"cacheHitPercent":60.0
        })
    );
    let yesterday = summary(rows, days, days.yesterday);
    assert_eq!(yesterday["durationMs"], 1000);
    assert_eq!(yesterday["workers"], 4);
    assert_eq!(yesterday["tokens"], 0);
    assert!(yesterday["cacheHitPercent"].is_null());
}

#[test]
fn daily_coverage_survives_restart_and_distinguishes_free_missing_and_late_costs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot-usage.json");
    let days = days();
    let mut book = Book::default();
    let bill = |book: &mut Book, session: &str, backend, usage: Value| {
        let event = Event::usage(&json!({"backend":backend,"event":{"usage":usage}})).unwrap();
        book.observe(owner(session), event, days, "bot".into(), false);
    };
    let today = |book: &Book| summary(&book.bots["bot"], days, days.today);
    let claude = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);
    bill(&mut book, "claude", claude, json!({"inputTokens":10}));
    assert_eq!(today(&book)["costKnown"], false);
    bill(&mut book, "claude", claude, json!({"costUsd":0.25}));
    assert_eq!(today(&book)["costKnown"], true);
    assert_eq!(today(&book)["costPartial"], false);
    bill(
        &mut book,
        "codex",
        BackendId::ProviderCli(ProviderCliKind::Codex),
        json!({"outputTokens":20}),
    );
    assert_eq!(today(&book)["chatCostPartial"], true);
    let free =
        Event::message(&json!({"role":"assistant","usage":{"input":30,"cost":{"total":0.0}}}))
            .unwrap();
    book.observe(owner("free"), free, days, "bot".into(), true);
    book.save(&path);
    let restored = today(&Book::load(&path));
    assert_eq!(restored["workerCostKnown"], true);
    assert_eq!(restored["workerCostPartial"], false);
    assert_eq!(restored["cost"], 0.25);
    assert_eq!(restored["costPartial"], true);
    assert_eq!(restored["tokens"], 60);
}

#[test]
fn legacy_positive_costs_are_preserved_and_unpriced_history_is_partial() {
    let days = days();
    let mut records = Records::default();
    for (session, cost) in [("old", 0.125), ("unknown", 0.)] {
        let value = serde_json::from_value(json!({
            "tokens":10,"prompt":5,"cached":0,"duration":10,"cost":cost
        }))
        .unwrap();
        records
            .entry(session.into())
            .or_default()
            .live
            .insert(days.today, value);
    }
    let day = summary(&records, days, days.today);
    assert_eq!(day["costKnown"], true);
    assert_eq!(day["costPartial"], true);
    assert_eq!(day["cost"], 0.125);
}

#[test]
fn local_calendar_rollover_and_overlaps_are_per_session() {
    let days = days();
    assert_eq!(
        days.yesterday,
        local_instant(2026, 12, 14, 0, 0).unwrap() as u64 * 1000
    );
    assert_eq!(Days::new(days.today - 1).unwrap().today, days.yesterday);
    assert_eq!(Days::new(days.today).unwrap().today, days.today);
    let mut records = Records::default();
    let rows = || {
        vec![
            Sample {
                session: "home".into(),
                at: days.today - 10,
                duration: 20,
                tokens: 20,
                ..Default::default()
            },
            Sample {
                session: "home".into(),
                at: days.today,
                duration: 20,
                tokens: 100,
                prompt: 80,
                cached: 40,
                ..Default::default()
            },
            Sample {
                session: "worker".into(),
                at: days.today,
                duration: 20,
                tokens: 40,
                prompt: 20,
                cached: 20,
                ..Default::default()
            },
        ]
    };
    for _ in 0..2 {
        merge(&mut records, rows(), days, &HashSet::from(["home".into()]));
    }
    let yesterday = summary(&records, days, days.yesterday);
    assert_eq!(yesterday["tokens"], 20);
    assert_eq!(yesterday["durationMs"], 10);
    let today = summary(&records, days, days.today);
    assert_eq!(today["durationMs"], 40);
    assert_eq!(today["workers"], 1);
    assert_eq!(today["cacheHitPercent"], 60.0);
    assert_eq!(today["tokens"], 140);
}

#[test]
fn a_live_worker_promoted_from_a_tab_is_not_a_second_session() {
    let days = days();
    let mut book = Book::default();
    book.observe(
        owner("tmp"),
        Event::Start,
        Days::new(days.now - 50).unwrap(),
        "a".into(),
        true,
    );
    let usage = Event::Bill(Totals {
        tokens: 100,
        ..Default::default()
    });
    book.observe(
        Owner {
            session: "saved".into(),
            ..owner("tmp")
        },
        usage,
        days,
        "a".into(),
        true,
    );
    let records = &book.bots["a"];
    assert_eq!(records.len(), 1);
    let today = summary(records, days, days.today);
    assert_eq!(today["workers"], 1);
    assert_eq!(today["workerTokens"], 100);
    assert_eq!(today["durationMs"], 50);
    book.observe(
        Owner {
            session: "saved".into(),
            ..owner("tmp")
        },
        Event::End,
        days,
        "a".into(),
        true,
    );
    assert!(book.tabs.is_empty());
    let later = Days::new(days.now + 60000).unwrap();
    assert_eq!(summary(&book.bots["a"], later, days.today), today);
}

#[tokio::test]
async fn bot_home_and_side_chat_recover_a_retired_item_and_ignore_other_bots() {
    use crate::agentctl::{
        journal::{items::ItemLink, system_clock},
        service::{AgentControl, Files},
    };
    use crate::ports::Port;
    use crate::server::Events;
    let _guard = crate::ipc::TEST_LOCK.lock().await;
    let (events, _tx, _rx) = Events::capture();
    let state = serde_json::from_value(json!({"enabled":true,"tabs":[]})).unwrap();
    let port = Port::open(&events, PORT, state).unwrap();
    let control = AgentControl::new(
        port,
        Default::default(),
        &Files::default(),
        Default::default(),
        system_clock(),
    )
    .unwrap();
    let days = days();
    control.bots().add(BotRecord {
        id: "bot".into(),
        home: Some("home".into()),
        sessions: vec!["side".into()],
        ..Default::default()
    });
    for (id, bot) in [("retired", "bot"), ("foreign", "other")] {
        let item = ItemRecord {
            id: id.into(),
            bot: bot.into(),
            session: "home".into(),
            status: "done".into(),
            number: 1,
            work: Some(
                serde_json::from_value(
                    json!({"generation":1,"requestedBy":"home","session":id,"effectKey":id}),
                )
                .unwrap(),
            ),
            created_at: crate::clock::iso(days.yesterday + 1),
            closed: Some((days.today - 1) as f64),
            links: vec![ItemLink {
                kind: "session".into(),
                target: id.into(),
                total_tokens: Some(245),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(receipt(&item, id, days), Some((days.yesterday, 245)));
        control.items().add(item).unwrap();
    }
    service::test_register(PORT, control.clone());
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            service::test_unregister(PORT)
        }
    }
    let _cleanup = Cleanup;
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::default();
    let mut child = owner("live");
    child.parents.push("side".into());
    let (id, worker) = child.resolve().unwrap();
    assert!(worker);
    book.observe(
        child,
        Event::Bill(Totals {
            tokens: 42,
            ..Default::default()
        }),
        days,
        id,
        worker,
    );
    for chat in ["home", "side"] {
        let totals = book.read(dir.path(), owner(chat), days).await.unwrap();
        assert_eq!(totals["yesterday"]["workerTokens"], 245);
        assert_eq!(totals["yesterday"]["costKnown"], false);
        assert_eq!(totals["yesterday"]["costPartial"], false);
        assert_eq!(totals["yesterday"]["workers"], 1);
        assert_eq!(totals["today"]["workerTokens"], 42);
    }
    assert!(
        book.read(dir.path(), owner("ordinary"), days)
            .await
            .is_none()
    );
    control.host.port().close();
}
