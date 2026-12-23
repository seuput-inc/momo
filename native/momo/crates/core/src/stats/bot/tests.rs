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
        workers: [
            ("opened", Some(WorkerOrigin::Opened)),
            ("legacy", None),
            ("observed", Some(WorkerOrigin::Observed)),
            ("handed", Some(WorkerOrigin::Handed)),
        ]
        .into_iter()
        .map(|(session, origin)| BotWorker {
            session: session.into(),
            origin,
            ..Default::default()
        })
        .collect(),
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
    for session in ["observed", "handed"] {
        assert_eq!(owner(session).resolve(), None);
    }
    for session in ["opened", "legacy"] {
        assert_eq!(owner(session).resolve(), Some(("bot".into(), true)));
    }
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
        assert!(book.scanned.contains("opened") && book.scanned.contains("legacy"));
        assert!(!book.scanned.contains("observed") && !book.scanned.contains("handed"));
    }
    assert!(
        book.read(dir.path(), owner("ordinary"), days)
            .await
            .is_none()
    );
    control.host.port().close();
}

#[test]
fn subscription_cost_uses_uncached_input_and_preserves_provider_deltas() {
    let bill = |kind, model: &str, input, cost: Option<f64>| {
        let Some(Event::Bill(t)) = Event::usage(&json!({
            "backend":BackendId::ProviderCli(kind),
            "event":{"usage":{"model":model,"inputTokens":input,"cacheReadTokens":60000,
                "outputTokens":10000,"costUsd":cost}}
        })) else {
            panic!("expected bill")
        };
        t.cost_known.then_some(t.cost)
    };
    use ProviderCliKind::*;
    assert_eq!(
        bill(Codex, "openai/gpt-5.4-2026-03-05", 100000, None),
        Some(0.265)
    );
    assert_eq!(
        bill(Antigravity, "gemini-3.1-pro", 40000, None),
        Some(0.212)
    );
    assert_eq!(
        bill(ClaudeCode, "claude-sonnet-4-6", 40000, None),
        Some(0.288)
    );
    assert_eq!(
        bill(ClaudeCode, "claude-sonnet-4-6", 40000, Some(0.1)),
        Some(0.1)
    );
    assert_eq!(
        bill(ClaudeCode, "claude-sonnet-4-6", 40000, Some(0.)),
        Some(0.)
    );
    assert_eq!(bill(Antigravity, "gemini-unpriced", 40000, None), None);
}

#[test]
fn streamed_estimates_are_replaced_only_for_the_settled_turn() {
    let days = days();
    let mut book = Book::default();
    let observe =
        |book: &mut Book, event| book.observe(owner("a"), event, days, "bot".into(), false);
    let event = |usage| {
        Event::usage(&json!({"backend":BackendId::ProviderCli(ProviderCliKind::ClaudeCode),"event":{"usage":usage}})).unwrap()
    };
    let call = || event(json!({"model":"claude-sonnet-4-6","inputTokens":10000}));
    let today = |book: &Book| summary(&book.bots["bot"], days, days.today);
    observe(&mut book, Event::Start);
    observe(&mut book, call());
    observe(&mut book, Event::End);
    observe(&mut book, Event::Start);
    observe(&mut book, call());
    observe(
        &mut book,
        event(json!({"model":"unlisted","inputTokens":200})),
    );
    assert_eq!(today(&book)["costPartial"], true);
    assert_eq!(today(&book)["cost"], 0.06);
    observe(&mut book, event(json!({"costUsd":0.5})));
    assert_eq!(today(&book)["cost"], 0.53);
    assert_eq!(today(&book)["costPartial"], false);
    assert_eq!(today(&book)["tokens"], 20200);
}

#[test]
fn old_live_ledger_uses_journal_models_for_both_days_once() {
    use crate::agent::{
        AdapterRegistry, ConversationMessage,
        backends::direct_api::ReplyMeta,
        journal::{JournalEntry, JournalHeader, JournalStore},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bot-usage.json");
    let store = JournalStore::new(dir.path().join("agent-journals"));
    let backend = BackendId::ProviderCli(ProviderCliKind::Codex);
    let id = AdapterRegistry::journal_id(backend, "chat").unwrap();
    let mut header = JournalHeader::new(&id, backend);
    header.model = Some("gpt-5.4".into());
    store.create_new(&header).unwrap();
    let days = days();
    let old = json!({"tokens":110000,"prompt":100000,"cached":60000,"duration":91,"cost":0,"costKnown":false});
    std::fs::write(
        &path,
        json!({"bots":{"bot":{"chat":{"worker":false,"first_live":days.yesterday,"history":{},
            "live":{(days.today.to_string()):old,(days.yesterday.to_string()):old}
        }}}})
        .to_string(),
    )
    .unwrap();
    for (seq, day, model) in [
        (1, days.yesterday, "gpt-5.4"),
        (3, days.today, "gpt-6.3-astra"),
    ] {
        store
            .append_entry(
                &id,
                &JournalEntry::Usage {
                    seq,
                    timestamp_ms: day + 1,
                    usage: TokenUsage {
                        input_tokens: 100000,
                        cache_read_tokens: 60000,
                        output_tokens: 10000,
                        ..Default::default()
                    },
                },
            )
            .unwrap();
        let mut message = ConversationMessage::assistant("answer");
        message.reply = Some(Box::new(ReplyMeta {
            model: Some(model.into()),
            usage: serde_json::from_value(json!({"recorded":true,"input":40000})).unwrap(),
            ..Default::default()
        }));
        store
            .append_entry(
                &id,
                &JournalEntry::Message {
                    seq: seq + 1,
                    timestamp_ms: day + 2,
                    message,
                },
            )
            .unwrap();
    }
    let sessions = HashSet::from(["chat".to_owned()]);
    for _ in 0..2 {
        let mut book = Book::load(&path);
        let records = book.bots.get_mut("bot").unwrap();
        merge(
            records,
            journals::read(dir.path(), &sessions, days.yesterday, days.now),
            days,
            &sessions,
        );
        for (day, expected) in [(days.yesterday, 0.265), (days.today, 0.744)] {
            let result = summary(records, days, day);
            assert_eq!(result["cost"], expected);
            assert_eq!(result["tokens"], 110000);
            assert_eq!(result["durationMs"], 91);
            assert_eq!(result["costKnown"], true);
            assert_eq!(result["costPartial"], false);
        }
        book.save(&path);
    }
    let restored = store.catalog_mail(&id).unwrap();
    assert_eq!(restored.usage_records.len(), 2);
    assert_eq!(restored.usage_records[1].cost_usd, Some(0.744));
}

#[test]
fn dashboard_and_live_stock_messages_keep_explicit_zero_and_agree_on_missing_cost() {
    for (price, expected) in [(None, 0.265), (Some(0.), 0.), (Some(0.8), 0.8)] {
        let row: DashboardRow = serde_json::from_value(json!({
            "at":1,"duration":3,"session":"stock","tokens":110000,
            "model":"gpt-5.4","input_tokens":40000,"output_tokens":10000,
            "cache_read_tokens":60000,"cache_write_tokens":0,"cost":price
        }))
        .unwrap();
        let sample = Sample::from(row);
        let Some(Event::Bill(bill)) = Event::message(&json!({
            "role":"assistant","model":"gpt-5.4","usage":{
                "input":40000,"output":10000,"cacheRead":60000,"cost":{"total":price}
            }
        })) else {
            panic!("stock bill")
        };
        assert_eq!(sample.cost, Some(expected));
        assert_eq!(bill.cost, expected);
        assert_eq!(sample.tokens, bill.tokens);
    }
}
