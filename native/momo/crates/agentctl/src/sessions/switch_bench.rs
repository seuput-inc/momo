//! What opening a saved conversation costs here with many sessions on disk: an explicit measurement, never a gate.
//! `MOMO_SWITCH_SESSIONS` (300), `MOMO_SWITCH_TURNS` (2500, four rows each) and `MOMO_SWITCH_WORKERS` (400) size it.
//! `cargo test -p momo-agentctl --lib sessions::switch_bench -- --ignored --nocapture`

use std::path::Path;
use std::time::Instant;

use serde_json::{Value, json};

use crate::agent::backends::direct_api::{ConversationMessage, RecordedToolCall};
use crate::agent::journal::{JournalEntry, JournalHeader, JournalStore, cli_journal_id};
use crate::agent::types::{BackendId, ProviderCliKind};

fn size(name: &str, or: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(or)
}

fn timed<T>(name: &str, runs: usize, mut work: impl FnMut() -> T) -> T {
    let mut spent = Vec::new();
    let mut last = None;
    for _ in 0..runs {
        let start = Instant::now();
        last = Some(work());
        spent.push(start.elapsed().as_secs_f64() * 1e3);
    }
    spent.sort_by(f64::total_cmp);
    println!(
        "SWITCH {}",
        json!({"step":name,"runs":runs,"p50Ms":spent[runs / 2],"maxMs":spent[runs - 1]})
    );
    last.unwrap()
}

const BACKEND: BackendId = BackendId::ProviderCli(ProviderCliKind::ClaudeCode);

fn entries(turns: usize) -> Vec<JournalEntry> {
    let prose = "The row waits for its data before the assertion reads it. ".repeat(12);
    let output = "src/renderer/lib/wait-for.ts:12: const row = await find(row);\n".repeat(40);
    let mut rows = Vec::new();
    let mut push = |message| {
        let seq = rows.len() as u64 + 1;
        rows.push(JournalEntry::Message {
            seq,
            timestamp_ms: 1_700_000_000_000 + seq,
            message,
        });
    };
    for turn in 0..turns {
        let call = format!("call-{turn}");
        push(ConversationMessage::user(format!("Turn {turn}: {prose}")));
        push(ConversationMessage::assistant_with_tools(
            prose.clone(),
            vec![RecordedToolCall {
                call_id: call.clone(),
                name: "Bash".into(),
                arguments: json!({"command":format!("rg -n find {turn}")}),
            }],
        ));
        push(ConversationMessage::tool_result(
            call,
            "Bash",
            output.clone(),
            false,
        ));
        push(ConversationMessage::assistant(prose.clone()));
    }
    rows
}

fn journal(root: &Path, native: &str, turns: usize) -> String {
    let store = JournalStore::new(root.join("agent-journals"));
    let id = cli_journal_id(BACKEND, native);
    let mut header = JournalHeader::new(&id, BACKEND);
    header.cwd = Some(root.to_owned());
    header.metadata = [
        ("catalogNativeId", native),
        ("accountId", "account"),
        ("catalogTitle", "Synthetic session"),
    ]
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .into();
    let path = store.create_new(&header).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    for entry in entries(turns) {
        serde_json::to_writer(&mut bytes, &entry).unwrap();
        bytes.push(b'\n');
    }
    std::fs::write(path, bytes).unwrap();
    id
}

#[test]
#[ignore = "explicit measurement"]
fn opening_a_saved_conversation_among_many() {
    let root = super::tests::temp("switch-bench").canonicalize().unwrap();
    std::fs::write(
        root.join("accounts.json"),
        json!({"version":1,"accounts":[{"id":"account","backend":BACKEND,"label":"A","enabled":true}]})
            .to_string(),
    )
    .unwrap();
    let receipts: Vec<Value> = (0..size("MOMO_SWITCH_WORKERS", 400))
        .map(|at| {
            json!({"peer":"peer","tab":format!("tab-{at}"),"opened":true,"confirmed":true,
            "session":format!("00000000-0000-4000-9000-{at:012}"),
            "item":format!("item-{at}"),"generation":1,"effectKey":format!("open-{at}")})
        })
        .collect();
    std::fs::write(
        root.join("paired-item-opens.json"),
        json!(receipts).to_string(),
    )
    .unwrap();
    assert!(
        crate::agentctl::service::paired_item::bound_sessions(&root).is_some(),
        "the synthetic receipts must parse"
    );
    for at in 0..size("MOMO_SWITCH_SESSIONS", 300) {
        journal(&root, &format!("00000000-0000-4000-8000-{at:012}"), 2);
    }
    let native = "10000000-0000-4000-8000-000000000001";
    let id = journal(&root, native, size("MOMO_SWITCH_TURNS", 2500));
    let store = JournalStore::new(root.join("agent-journals"));
    let bytes = store.path_for(&id).unwrap().metadata().unwrap().len();
    println!("SWITCH {}", json!({"journalBytes":bytes}));
    let reference = super::journal_ref(BACKEND, &id);
    let scope =
        json!({"profile":root,"bots":{"root":root.join("bots"),"file":root.join("bots.json")}});
    let lookup = || {
        let mut params = scope.clone();
        params["sessionRef"] = json!(reference);
        serde_json::from_value(params).unwrap()
    };
    let listed = timed("catalog list (every open re-read it)", 5, || {
        let mut params = scope.clone();
        params["device"] = json!("bench");
        params["stock"] = json!([]);
        params["lanes"] = json!([]);
        super::catalog::list(serde_json::from_value(params).unwrap()).unwrap()
    });
    assert!(listed.result.get().contains(&reference));
    timed("resume handle of one ref", 5, || {
        super::catalog::tab_resume(lookup()).unwrap()
    });
    let rows = timed("whole transcript (sessions.messages)", 3, || {
        super::catalog::history(lookup()).unwrap()
    });
    println!(
        "SWITCH {}",
        json!({"rows":rows.len(),"replyBytes":serde_json::to_vec(&rows).unwrap().len()})
    );
    let mut open = scope.clone();
    open["device"] = json!("bench");
    open["lanes"] = json!([]);
    open["sessionRef"] = json!(reference);
    let opened = timed("one row of an open (sessions::opened)", 5, || {
        super::catalog::opened(serde_json::from_value(open.clone()).unwrap()).unwrap()
    });
    assert_eq!(serde_json::json!(opened)["path"], reference);
    let end = timed("stored tail (sessions.tail)", 5, || {
        super::catalog::tail(lookup()).unwrap().1
    });
    println!(
        "SWITCH {}",
        json!({"tailRows":end.len(),"tailBytes":serde_json::to_vec(&end).unwrap().len()})
    );
    timed("lane replay (load_by_ref)", 3, || {
        store.load_by_ref(&id).unwrap()
    });
    std::fs::remove_dir_all(root).unwrap();
}
