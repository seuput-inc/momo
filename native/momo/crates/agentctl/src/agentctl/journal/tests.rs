//! The journals, against what the TypeScript wrote (`captured.json`: every op of a case run through the TypeScript
//! modules, with the answer and the file's text after each step) and the TypeScript tests' own cases.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::call_journal::{
    CALL_JOURNAL_MAX, CALL_JOURNAL_TTL_MS, CallBegin, CallJournal, CallResult, parse_intent,
};
use super::mail_outbox::{
    MAIL_OUTBOX_MAX, MAIL_OUTBOX_TTL_MS, MailAnswer, MailOutbox, OutboxMail, RedeliverDeps,
    redeliver_mail,
};
use super::pending_cleanups::{PendingCleanup, PendingCleanups};
use super::send_outbox::{
    HandOver, OutboxSend, OwedDeps, SEND_OUTBOX_MAX, SendOutbox, SentAnswer, deliver_owed,
    redeliver_sends,
};
use super::session_fates::{FatedSession, SessionFates, fate_when};
use super::{Clock, js_number};

fn captured() -> Value {
    serde_json::from_str(include_str!("captured.json")).unwrap()
}

struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        Dir(crate::fs::disk::make_temp_dir("momo-journal-").unwrap())
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn clock_at(start: f64) -> (Clock, Arc<Mutex<f64>>) {
    let now = Arc::new(Mutex::new(start));
    let read = now.clone();
    (Arc::new(move || *read.lock().unwrap()), now)
}

fn text_of(file: &Option<PathBuf>) -> Option<String> {
    file.as_deref()
        .and_then(|file| std::fs::read_to_string(file).ok())
}

/// A case's setup: its file (when it has one) with the text it starts with, and its clock.
fn start(case: &Value, dir: &Dir, name: &str) -> (Option<PathBuf>, Clock, Arc<Mutex<f64>>) {
    let file = case["file"].as_bool().unwrap().then(|| dir.file(name));
    if let (Some(file), Some(initial)) = (&file, case["initial"].as_str()) {
        std::fs::write(file, initial).unwrap();
    }
    let (clock, now) = clock_at(case["now"].as_f64().unwrap());
    (file, clock, now)
}

/// The step's answer and file text must be the TypeScript's, byte for byte.
fn check(case: &Value, i: usize, step: &Value, out: &Value, file: &Option<PathBuf>) {
    let name = case["name"].as_str().unwrap();
    let op = &case["ops"][i];
    assert_eq!(
        out.to_string(),
        step["out"].to_string(),
        "{name}: op {i} {op}"
    );
    if let Some(expected) = step.get("file") {
        assert_eq!(
            text_of(file).as_deref(),
            expected.as_str(),
            "{name}: file after op {i} {op}"
        );
    }
}

fn str_of(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

fn opt_str(value: &Value) -> Option<&str> {
    value.as_str()
}

#[test]
fn call_journal_replays_the_typescripts() {
    let data = captured();
    for case in data["callJournal"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, now) = start(case, &dir, "calls.json");
        let mut journal = CallJournal::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let out = match op["op"].as_str().unwrap() {
                "now" => {
                    *now.lock().unwrap() = op["ms"].as_f64().unwrap();
                    Value::Null
                }
                "get" => journal
                    .get(op["key"].as_str().unwrap())
                    .map_or(Value::Null, |record| record.to_json()),
                "begin" => {
                    let record = &op["record"];
                    journal
                        .begin(CallBegin {
                            key: str_of(&record["key"]),
                            tool: str_of(&record["tool"]),
                            caller_tab_id: str_of(&record["callerTabId"]),
                            intent: record.get("intent").and_then(parse_intent),
                            opened: record.get("opened").map(|opened| {
                                opened.as_array().unwrap().iter().map(str_of).collect()
                            }),
                        })
                        .unwrap();
                    Value::Null
                }
                "finish" => {
                    let result = &op["result"];
                    journal
                        .finish(
                            op["key"].as_str().unwrap(),
                            CallResult {
                                text: str_of(&result["text"]),
                                is_error: result["isError"].as_bool().unwrap(),
                            },
                        )
                        .unwrap();
                    Value::Null
                }
                "note" => {
                    journal
                        .note(op["key"].as_str().unwrap(), op["tab"].as_str().unwrap())
                        .unwrap();
                    Value::Null
                }
                "ack" => {
                    journal.acknowledge(op["callId"].as_str().unwrap()).unwrap();
                    Value::Null
                }
                "count" => Value::String(
                    (0..503)
                        .map(|i| {
                            if journal.get(&format!("k{i}")).is_some() {
                                '1'
                            } else {
                                '0'
                            }
                        })
                        .collect(),
                ),
                other => panic!("{other}"),
            };
            check(case, i, &case["steps"][i], &out, &file);
        }
    }
}

fn send_entry(value: &Value) -> OutboxSend {
    super::send_outbox::parse_entry(value).unwrap()
}

fn entry_ref(entry: &OutboxSend) -> (String, Option<String>, String) {
    (
        entry.session_path.clone(),
        entry.device.clone(),
        entry.mark.clone(),
    )
}

#[test]
fn send_outbox_replays_the_typescripts() {
    let data = captured();
    for case in data["sendOutbox"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, now) = start(case, &dir, "send-outbox.json");
        let outbox = SendOutbox::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let list = |entries: Vec<OutboxSend>| {
                Value::Array(entries.iter().map(OutboxSend::to_json).collect())
            };
            let device = opt_str(&op["device"]);
            let out = match op["op"].as_str().unwrap() {
                "now" => {
                    *now.lock().unwrap() = op["ms"].as_f64().unwrap();
                    Value::Null
                }
                "keep" => {
                    outbox.keep(send_entry(&op["entry"]));
                    Value::Null
                }
                "handed" => {
                    outbox.handed(&send_entry(&op["entry"]), op["instance"].as_str().unwrap());
                    Value::Null
                }
                "settle" => {
                    let (path, device, mark) = entry_ref(&send_entry(&op["entry"]));
                    outbox.settle(&path, device.as_deref(), &mark);
                    Value::Null
                }
                "pending" => list(outbox.pending()),
                "owedTo" => list(outbox.owed_to(op["path"].as_str().unwrap(), device)),
                "lastDispatch" => {
                    json!(outbox.last_dispatch(op["path"].as_str().unwrap(), device))
                }
                "waiting" => outbox
                    .waiting(
                        op["from"].as_str().unwrap(),
                        op["path"].as_str().unwrap(),
                        device,
                        op["body"].as_str().unwrap(),
                        "",
                    )
                    .map_or(Value::Null, |entry| entry.to_json()),
                other => panic!("{other}"),
            };
            check(case, i, &case["steps"][i], &out, &file);
        }
    }
}

/// A receiver omp the case describes (the capture script's `fakeSendDeps`).
struct SendEnv {
    env: Value,
    log: Mutex<Value>,
}

impl SendEnv {
    fn new(env: &Value) -> SendEnv {
        SendEnv {
            env: env.clone(),
            log: Mutex::new(json!({"looked": [], "sentMarks": [], "prompts": [], "drained": []})),
        }
    }

    fn push(&self, list: &str, item: Value) {
        self.log.lock().unwrap()[list]
            .as_array_mut()
            .unwrap()
            .push(item);
    }
}

impl OwedDeps for SendEnv {
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String> {
        self.push("looked", json!([session_path, device]));
        self.env["tab"].as_str().map(str::to_owned)
    }

    async fn sent(&self, tab_id: &str, marks: &[String]) -> Option<SentAnswer> {
        self.push("sentMarks", json!([tab_id, marks]));
        let sent = &self.env["sent"];
        if sent.is_null() || sent.is_string() {
            return None;
        }
        let held: Vec<String> = sent["journaled"]
            .as_array()
            .unwrap()
            .iter()
            .map(str_of)
            .collect();
        Some(SentAnswer {
            instance: str_of(&sent["instance"]),
            withdrawn: Vec::new(),
            journaled: marks
                .iter()
                .filter(|mark| held.contains(mark))
                .cloned()
                .collect(),
        })
    }

    async fn prompt(&self, tab_id: &str, entry: &OutboxSend) -> HandOver {
        self.push("prompts", json!([tab_id, entry.mark]));
        let refused = self.env["refuse"]
            .as_array()
            .is_some_and(|marks| marks.iter().any(|mark| mark == &json!(entry.mark)));
        match self.env["prompt"].as_str() {
            Some("throw" | "refused") => HandOver::Refused,
            _ if refused => HandOver::Refused,
            _ => HandOver::Handed,
        }
    }

    async fn drained(&self, tab_id: &str) -> bool {
        self.push("drained", json!(tab_id));
        self.env["drained"] == json!(true)
    }
}

#[tokio::test]
async fn send_delivery_replays_the_typescripts() {
    let data = captured();
    for case in data["sendDelivery"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, _) = start(case, &dir, "send-outbox.json");
        let outbox = SendOutbox::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let deps = SendEnv::new(&op["env"]);
            let kind = op["op"].as_str().unwrap();
            let mut res: Option<Value> = None;
            match kind {
                "keep" => outbox.keep(send_entry(&op["entry"])),
                "handed" => {
                    outbox.handed(&send_entry(&op["entry"]), op["instance"].as_str().unwrap())
                }
                "pending" => {
                    res = Some(Value::Array(
                        outbox.pending().iter().map(OutboxSend::to_json).collect(),
                    ));
                }
                "deliver" => {
                    res = Some(json!(
                        deliver_owed(
                            &outbox,
                            &deps,
                            op["path"].as_str().unwrap(),
                            opt_str(&op["device"])
                        )
                        .await
                    ));
                }
                "redeliver" => redeliver_sends(&outbox, &deps).await,
                other => panic!("{other}"),
            }
            let mut out = serde_json::Map::new();
            if let Some(res) = res {
                out.insert("res".into(), res);
            }
            out.insert(
                "log".into(),
                if matches!(kind, "keep" | "handed" | "pending") {
                    Value::Null
                } else {
                    deps.log.lock().unwrap().clone()
                },
            );
            check(case, i, &case["steps"][i], &Value::Object(out), &file);
        }
    }
}

fn mail_entry(value: &Value) -> OutboxMail {
    super::mail_outbox::parse_entry(value).unwrap()
}

#[test]
fn mail_outbox_replays_the_typescripts() {
    let data = captured();
    for case in data["mailOutbox"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, _) = start(case, &dir, "mail-outbox.json");
        let outbox = MailOutbox::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let out = match op["op"].as_str().unwrap() {
                "keep" => {
                    outbox.keep(mail_entry(&op["entry"]));
                    Value::Null
                }
                "settle" => {
                    outbox.settle(op["id"].as_str().unwrap());
                    Value::Null
                }
                "pending" => {
                    Value::Array(outbox.pending().iter().map(OutboxMail::to_json).collect())
                }
                other => panic!("{other}"),
            };
            check(case, i, &case["steps"][i], &out, &file);
        }
    }
}

struct MailEnv {
    env: Value,
    log: Mutex<Value>,
}

impl RedeliverDeps for MailEnv {
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String> {
        self.log.lock().unwrap()["looked"]
            .as_array_mut()
            .unwrap()
            .push(json!([session_path, device]));
        self.env["tabs"][session_path]
            .as_str()
            .or(self.env["tab"].as_str())
            .map(str::to_owned)
    }

    async fn send(&self, tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
        self.log.lock().unwrap()["sent"]
            .as_array_mut()
            .unwrap()
            .push(json!([tab_id, mail.id]));
        let answer = &self.env["answers"][mail.id.as_str()];
        if !answer.is_object() {
            return None;
        }
        Some(MailAnswer {
            duplicate: answer["duplicate"] == json!(true),
            journaled: answer["journaled"] == json!(true),
        })
    }
}

#[tokio::test]
async fn mail_redelivery_replays_the_typescripts() {
    let data = captured();
    for case in data["mailRedeliver"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, _) = start(case, &dir, "mail-outbox.json");
        let outbox = MailOutbox::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let kind = op["op"].as_str().unwrap();
            let deps = MailEnv {
                env: op["env"].clone(),
                log: Mutex::new(json!({"looked": [], "sent": []})),
            };
            let mut out = serde_json::Map::new();
            match kind {
                "keep" => outbox.keep(mail_entry(&op["entry"])),
                "pending" => {
                    out.insert(
                        "res".into(),
                        Value::Array(outbox.pending().iter().map(OutboxMail::to_json).collect()),
                    );
                }
                "redeliver" => redeliver_mail(&outbox, &deps).await,
                other => panic!("{other}"),
            }
            out.insert(
                "log".into(),
                if kind == "redeliver" {
                    deps.log.lock().unwrap().clone()
                } else {
                    Value::Null
                },
            );
            check(case, i, &case["steps"][i], &Value::Object(out), &file);
        }
    }
}

fn fated(value: &Value) -> FatedSession {
    let non_empty = |key: &str| value[key].as_str().map(str::to_owned);
    FatedSession {
        native_handle: None,
        ids: value["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(str_of)
            .collect(),
        path: non_empty("path"),
        device: non_empty("device"),
        title: str_of(&value["title"]),
        hidden: value["hidden"] == json!(true),
        cwd: str_of(&value["cwd"]),
        opened_by_session: non_empty("openedBySession"),
        opened_by_device: non_empty("openedByDevice"),
    }
}

#[test]
fn session_fates_replays_the_typescripts() {
    let data = captured();
    for case in data["sessionFates"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, clock, now) = start(case, &dir, "fates.json");
        let mut fates = SessionFates::with_clock(file.clone(), clock);
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let fate = |found: Option<super::session_fates::SessionFate>| {
                found.map_or(Value::Null, |fate| fate.to_json())
            };
            let out = match op["op"].as_str().unwrap() {
                "now" => {
                    *now.lock().unwrap() = op["ms"].as_f64().unwrap();
                    Value::Null
                }
                "closed" => {
                    fates.closed(fated(&op["session"]), op["by"].as_str().unwrap());
                    Value::Null
                }
                "deleted" => {
                    fates.deleted(
                        fated(&op["session"]),
                        op["by"].as_str().unwrap(),
                        op["at"].as_f64(),
                    );
                    Value::Null
                }
                "find" => fate(fates.find(op["id"].as_str().unwrap())),
                "of" => fate(fates.of(op["path"].as_str().unwrap(), opt_str(&op["device"]))),
                "fateWhen" => Value::String(fate_when(
                    op["at"].as_f64().unwrap(),
                    op["by"].as_str().unwrap(),
                )),
                other => panic!("{other}"),
            };
            check(case, i, &case["steps"][i], &out, &file);
        }
    }
}

fn cleanup(value: &Value) -> PendingCleanup {
    super::pending_cleanups::parse_cleanup(value).unwrap()
}

#[test]
fn pending_cleanups_replays_the_typescripts() {
    let data = captured();
    for case in data["pendingCleanups"].as_array().unwrap() {
        let dir = Dir::new();
        let (file, _, _) = start(case, &dir, "cleanups.json");
        let mut cleanups = PendingCleanups::new(file.clone());
        for (i, op) in case["ops"].as_array().unwrap().iter().enumerate() {
            let out = match op["op"].as_str().unwrap() {
                "add" => {
                    cleanups.add(cleanup(&op["c"]));
                    Value::Null
                }
                "drop" => {
                    cleanups.drop_cleanup(&cleanup(&op["c"]));
                    Value::Null
                }
                "take" => Value::Array(
                    cleanups
                        .take(op["caller"].as_str().unwrap())
                        .iter()
                        .map(PendingCleanup::to_json)
                        .collect(),
                ),
                other => panic!("{other}"),
            };
            check(case, i, &case["steps"][i], &out, &file);
        }
    }
}

// ---- the TypeScript tests' own cases (mail-outbox.test.ts, send-outbox.test.ts) ----

fn mail(id: &str) -> OutboxMail {
    OutboxMail {
        id: id.into(),
        session_path: "/s/boss.jsonl".into(),
        device: None,
        from: None,
        from_device: None,
        content: format!("<momo-mail>{id}</momo-mail>"),
        details: json!({"id": id, "kind": "done"}),
        delivery: super::super::rules::mail::MailDelivery {
            trigger_turn: true,
            aside: true,
        },
        attachments: None,
        attachments_corrupt: false,
        at: 1_000.0,
    }
}

fn fixed(now: f64) -> Clock {
    Arc::new(move || now)
}

fn ids(outbox: &MailOutbox) -> Vec<String> {
    outbox.pending().into_iter().map(|mail| mail.id).collect()
}

/// #781 review: the session a chat left held these reports; the one that took over never did. They are settled at the
/// move, and only those of that chat on this computer: a report it never took, another chat's and a paired device's
/// stay kept.
#[test]
fn reports_the_left_session_held_are_settled_at_the_move() {
    let outbox = MailOutbox::with_clock(None, fixed(2_000.0));
    let mut other = mail("other-chat");
    other.session_path = "/s/other.jsonl".into();
    let mut remote = mail("remote-1");
    remote.device = Some("dev-1".into());
    for kept in [mail("held-1"), mail("held-2"), mail("new-1"), other, remote] {
        outbox.keep(kept);
    }
    let held = ["held-1", "held-2", "other-chat", "remote-1"].map(String::from);
    outbox.settle_held("/s/boss.jsonl", &held);
    assert_eq!(ids(&outbox), vec!["new-1", "other-chat", "remote-1"]);
    assert_eq!(outbox.pending()[2].device.as_deref(), Some("dev-1"));
    outbox.settle_held("/s/boss.jsonl", &[]);
    assert_eq!(ids(&outbox).len(), 3);
}

#[test]
fn a_report_survives_a_relaunch_until_it_is_settled() {
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    let mut with_device = mail("a");
    with_device.device = Some("dev-1".into());
    MailOutbox::with_clock(Some(file.clone()), fixed(2_000.0)).keep(with_device.clone());
    let reopened = MailOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    assert_eq!(reopened.pending(), vec![with_device]);
    reopened.settle("a");
    assert!(
        MailOutbox::with_clock(Some(file), fixed(2_000.0))
            .pending()
            .is_empty()
    );
}

#[test]
fn done_repost_preserves_attempts_and_receipt_across_relanding_and_reload() {
    use super::attachments::{AttachedSet, AttachmentRef, LandedFile};
    use super::mail_outbox::Registration;
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    let open = || MailOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    let mut original = mail("settled");
    original.content = "Work is idle now".into();
    original.details["text"] = json!(original.content);
    let files = AttachedSet {
        files: vec![LandedFile {
            file: AttachmentRef {
                sha256: "a".repeat(64),
                name: "result".into(),
                mime_type: "text/plain".into(),
                size: 1,
            },
            path: "/up/result".into(),
            landed_at: 1_000.0,
            folder: None,
        }],
        ..Default::default()
    };
    original.attachments = Some(files.clone());
    let outbox = open();
    outbox.keep(original.clone());
    outbox.done_instructions(&original, "first".into()).unwrap();
    let mut renewed = files.clone();
    renewed.files[0].landed_at += 500.0;
    outbox.relanded(&original.id, &original.content, &original.details, &renewed);
    outbox.keep(original.clone());
    let outbox = open();
    let mut updated = original.clone();
    updated.attachments = Some(renewed.clone());
    assert_eq!(
        outbox.done_instructions(&updated, "next".into()).unwrap(),
        ["next", "first"]
    );

    let mut accepted = original.clone();
    accepted.content = "Work finished the earlier turn".into();
    accepted.details["text"] = json!(accepted.content);
    outbox.confirm_done(
        &original.id,
        (&original.content, &original.details),
        (&accepted.content, &accepted.details),
    );
    renewed.files[0].landed_at += 500.0;
    renewed.files[0].path = "/new/result".into();
    outbox.relanded(&accepted.id, &accepted.content, &accepted.details, &renewed);
    accepted.attachments = Some(renewed);
    let outbox = open();
    assert!(matches!(
        outbox.register(original.clone()),
        Registration::Retry(_)
    ));
    let mut changed = original.clone();
    changed.details["text"] = json!("Different report");
    assert!(matches!(outbox.register(changed), Registration::Conflict));
    let check_conflicts = |outbox: &MailOutbox| {
        let changes: [fn(&mut AttachmentRef); 4] = [
            |file| file.sha256 = "b".repeat(64),
            |file| file.name = "another".into(),
            |file| file.mime_type = "text/html".into(),
            |file| file.size += 1,
        ];
        for change in changes {
            let mut replaced = original.clone();
            change(&mut replaced.attachments.as_mut().unwrap().files[0].file);
            assert!(matches!(outbox.register(replaced), Registration::Conflict));
        }
    };
    check_conflicts(&outbox);
    assert!(
        outbox
            .done_instructions(&accepted, "later".into())
            .unwrap()
            .is_empty()
    );
    assert_eq!(outbox.pending(), [accepted.clone()]);
    outbox.settle(&original.id);
    let settled = open();
    check_conflicts(&settled);
    let mut other = original.clone();
    other.device = Some("other".into());
    assert!(matches!(settled.register(other), Registration::Conflict));
    assert!(matches!(
        settled.register(original.clone()),
        Registration::Settled
    ));
    assert!(matches!(settled.register(accepted), Registration::Settled));
    assert!(settled.pending().is_empty());
    assert!(settled.attachment_shas().is_empty());
    let expired = MailOutbox::with_clock(Some(file.clone()), fixed(MAIL_OUTBOX_TTL_MS + 2_000.0));
    original.at += MAIL_OUTBOX_TTL_MS;
    assert!(matches!(expired.register(original), Registration::New));
}

#[test]
fn done_repost_requires_the_same_sender_and_a_known_previous_tab() {
    use super::mail_outbox::Registration;
    let outbox = MailOutbox::with_clock(None, fixed(2_000.0));
    let mut first = mail("report");
    first.from = Some("/s/worker.jsonl".into());
    first.from_device = Some("host-a".into());
    first.details["from"] = json!("old");
    let register = |entry: OutboxMail, former: &[String]| {
        outbox.register_report(entry, Some("same input"), former)
    };
    assert!(matches!(register(first.clone(), &[]), Registration::New));
    let sent = (&*first.content, &first.details);
    outbox.confirm_done(&first.id, sent, sent);
    let mut restored = first.clone();
    restored.details["from"] = json!("new");
    let former = ["old".to_owned()];
    for settled in [false, true] {
        if settled {
            outbox.settle(&first.id);
        }
        assert!(matches!(
            register(restored.clone(), &[]),
            Registration::Conflict
        ));
        let mut other = restored.clone();
        other.from = Some("/s/other.jsonl".into());
        assert!(matches!(register(other, &former), Registration::Conflict));
        let mut other = restored.clone();
        other.from_device = Some("host-b".into());
        assert!(matches!(register(other, &former), Registration::Conflict));
        let result = register(restored.clone(), &former);
        assert!(matches!(
            (settled, result),
            (false, Registration::Retry(_)) | (true, Registration::Settled)
        ));
    }
}

#[test]
fn a_repeated_id_is_kept_once() {
    let outbox = MailOutbox::with_clock(None, fixed(2_000.0));
    outbox.keep(mail("a"));
    let mut newer = mail("a");
    newer.content = "newer".into();
    outbox.keep(newer);
    let contents: Vec<String> = outbox
        .pending()
        .into_iter()
        .map(|mail| mail.content)
        .collect();
    assert_eq!(contents, ["newer"]);
}

#[test]
fn a_report_past_its_age_and_the_oldest_past_the_bound_go() {
    let outbox = MailOutbox::with_clock(None, fixed(MAIL_OUTBOX_TTL_MS + 5_000.0));
    let mut old = mail("old");
    old.at = 1_000.0;
    outbox.keep(old);
    for n in 0..MAIL_OUTBOX_MAX + 3 {
        let mut entry = mail(&format!("m{n}"));
        entry.at = MAIL_OUTBOX_TTL_MS;
        outbox.keep(entry);
    }
    let held = ids(&outbox);
    assert_eq!(held.len(), MAIL_OUTBOX_MAX);
    assert_eq!(held[0], "m3");
    assert!(!held.contains(&"old".to_owned()));
}

#[test]
fn a_damaged_mail_file_and_its_non_reports_are_ignored() {
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    let mut text = Value::Array(vec![
        mail("ok").to_json(),
        json!({"id": "no-path"}),
        Value::Null,
        json!("x"),
    ]);
    std::fs::write(&file, text.to_string()).unwrap();
    assert_eq!(
        ids(&MailOutbox::with_clock(Some(file.clone()), fixed(2_000.0))),
        ["ok"]
    );
    text = json!("{not json");
    std::fs::write(&file, text.as_str().unwrap()).unwrap();
    assert!(MailOutbox::new(Some(file)).pending().is_empty());
}

#[test]
fn a_follow_up_an_earlier_build_kept_reads_as_an_aside() {
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    let mut old = mail("old").to_json();
    old["delivery"] = json!({"triggerTurn": true, "deliverAs": "followUp"});
    std::fs::write(&file, Value::Array(vec![old]).to_string()).unwrap();
    let outbox = MailOutbox::with_clock(Some(file), fixed(2_000.0));
    assert_eq!(
        outbox.pending()[0].delivery.to_json(),
        json!({"triggerTurn": true, "deliverAs": "aside"})
    );
}

#[test]
fn the_mail_file_is_written_when_a_report_is_kept() {
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    MailOutbox::with_clock(Some(file.clone()), fixed(2_000.0)).keep(mail("a"));
    let held: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(held.as_array().unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn the_outbox_files_are_private_and_the_call_journal_is_not_pinned() {
    use super::pending_cleanups::CleanupAction;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    let dir = Dir::new();
    let mode = |file: &Path| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
    let sends = dir.file("s.json");
    SendOutbox::with_clock(Some(sends.clone()), fixed(2_000.0))
        .keep(send_entry(&json!({"mark": "m", "sessionPath": "/p", "from": "f", "body": "b", "message": "x", "streamingBehavior": "steer", "at": 1_000})));
    assert_eq!(mode(&sends), 0o600);
    let mails = dir.file("m.json");
    MailOutbox::with_clock(Some(mails.clone()), fixed(2_000.0)).keep(mail("a"));
    assert_eq!(mode(&mails), 0o600);
    let fates = dir.file("f.json");
    SessionFates::with_clock(Some(fates.clone()), fixed(2_000.0)).closed(
        FatedSession {
            ids: vec!["a".into()],
            ..Default::default()
        },
        "x",
    );
    assert_eq!(mode(&fates), 0o600);
    let cleanups = dir.file("c.json");
    PendingCleanups::new(Some(cleanups.clone())).add(PendingCleanup {
        caller: "c".into(),
        path: None,
        device: None,
        tab_id: "t".into(),
        title: String::new(),
        action: CleanupAction::Stop,
        at: 1.0,
    });
    assert_eq!(mode(&cleanups), 0o600);
}

struct Mails {
    answers: Mutex<Vec<Option<MailAnswer>>>,
    sent: Mutex<Vec<String>>,
}

impl RedeliverDeps for Mails {
    fn tab_of(&self, session_path: &str, _device: Option<&str>) -> Option<String> {
        (session_path == "/s/boss.jsonl").then(|| "tab9".to_owned())
    }

    async fn send(&self, tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
        self.sent
            .lock()
            .unwrap()
            .push(format!("{tab_id}:{}", mail.id));
        let mut answers = self.answers.lock().unwrap();
        if answers.is_empty() {
            None
        } else {
            answers.remove(0)
        }
    }
}

#[tokio::test]
async fn redelivery_settles_once_the_journal_holds_the_report() {
    let outbox = MailOutbox::with_clock(None, fixed(2_000.0));
    outbox.keep(mail("a"));
    let deps = Mails {
        answers: Mutex::new(vec![
            Some(MailAnswer::default()),
            Some(MailAnswer {
                duplicate: true,
                journaled: false,
            }),
            Some(MailAnswer {
                duplicate: true,
                journaled: true,
            }),
        ]),
        sent: Mutex::new(Vec::new()),
    };
    redeliver_mail(&outbox, &deps).await;
    redeliver_mail(&outbox, &deps).await;
    assert_eq!(outbox.pending().len(), 1);
    redeliver_mail(&outbox, &deps).await;
    assert!(outbox.pending().is_empty());
    assert_eq!(*deps.sent.lock().unwrap(), ["tab9:a", "tab9:a", "tab9:a"]);
}

#[tokio::test]
async fn a_report_without_a_tab_or_an_answering_omp_waits_for_the_next_pass() {
    let outbox = MailOutbox::with_clock(None, fixed(2_000.0));
    let mut closed = mail("closed");
    closed.session_path = "/s/closed.jsonl".into();
    outbox.keep(closed);
    outbox.keep(mail("starting"));
    let deps = Mails {
        answers: Mutex::new(vec![None]),
        sent: Mutex::new(Vec::new()),
    };
    redeliver_mail(&outbox, &deps).await;
    assert_eq!(*deps.sent.lock().unwrap(), ["tab9:starting"]);
    assert_eq!(ids(&outbox), ["closed", "starting"]);
}

fn send(n: i64) -> OutboxSend {
    OutboxSend::new(
        format!("[momo dispatch d{n}:"),
        Some(n),
        "/s/kid.jsonl".into(),
        None,
        "/s/boss.jsonl".into(),
        format!("do part {n}"),
        format!("do part {n}\n\n[momo dispatch d{n}: report]"),
        1_000.0,
    )
}

/// A receiver omp as stock runs it: a prompt it is handed waits in its queue until the test journals it.
struct Omp {
    instance: &'static str,
    journal: Mutex<Vec<String>>,
    prompts: Mutex<Vec<String>>,
    refuse: bool,
    drained: bool,
    tab: Option<&'static str>,
    mute: bool,
    looked: Mutex<Vec<(String, Option<String>)>>,
}

impl Omp {
    fn new(instance: &'static str) -> Omp {
        Omp {
            instance,
            journal: Mutex::new(Vec::new()),
            prompts: Mutex::new(Vec::new()),
            refuse: false,
            drained: false,
            tab: Some("kid00009"),
            mute: false,
            looked: Mutex::new(Vec::new()),
        }
    }

    fn prompts(&self) -> Vec<String> {
        self.prompts.lock().unwrap().clone()
    }
}

impl OwedDeps for Omp {
    fn tab_of(&self, session_path: &str, device: Option<&str>) -> Option<String> {
        self.looked
            .lock()
            .unwrap()
            .push((session_path.to_owned(), device.map(str::to_owned)));
        self.tab.map(str::to_owned)
    }

    async fn sent(&self, _tab_id: &str, marks: &[String]) -> Option<SentAnswer> {
        if self.mute {
            return None;
        }
        let journal = self.journal.lock().unwrap();
        Some(SentAnswer {
            instance: self.instance.into(),
            withdrawn: Vec::new(),
            journaled: marks
                .iter()
                .filter(|mark| journal.contains(mark))
                .cloned()
                .collect(),
        })
    }

    async fn prompt(&self, _tab_id: &str, entry: &OutboxSend) -> HandOver {
        self.prompts.lock().unwrap().push(entry.mark.clone());
        if self.refuse {
            HandOver::Refused
        } else {
            HandOver::Handed
        }
    }

    async fn drained(&self, _tab_id: &str) -> bool {
        self.drained
    }
}

#[tokio::test]
async fn an_ended_omps_message_reaches_the_relaunched_omp_exactly_once() {
    let dir = Dir::new();
    let file = dir.file("send-outbox.json");
    let before = SendOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    before.keep(send(2));
    before.handed(&send(2), "omp-a");

    let outbox = SendOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    let next = Omp::new("omp-b");
    redeliver_sends(&outbox, &next).await;
    assert_eq!(next.prompts(), ["[momo dispatch d2:"]);
    redeliver_sends(&outbox, &next).await;
    assert_eq!(next.prompts().len(), 1);
    next.journal
        .lock()
        .unwrap()
        .push("[momo dispatch d2:".into());
    redeliver_sends(&outbox, &next).await;
    assert!(
        SendOutbox::with_clock(Some(file), fixed(2_000.0))
            .pending()
            .is_empty()
    );
    assert_eq!(next.prompts().len(), 1);
}

#[tokio::test]
async fn a_message_is_never_handed_again_to_its_omp_and_a_journaled_one_settles() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    for n in [1, 2] {
        outbox.keep(send(n));
        outbox.handed(&send(n), "omp-a");
    }
    let same = Omp::new("omp-a");
    same.journal
        .lock()
        .unwrap()
        .push("[momo dispatch d1:".into());
    redeliver_sends(&outbox, &same).await;
    assert!(same.prompts().is_empty());
    let left: Vec<Option<i64>> = outbox
        .pending()
        .iter()
        .map(|entry| entry.dispatch)
        .collect();
    assert_eq!(left, [Some(2)]);
}

#[tokio::test]
async fn a_withdrawn_queue_lets_the_message_go() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    outbox.keep(send(2));
    outbox.handed(&send(2), "omp-a");
    let mut withdrawn = Omp::new("omp-a");
    withdrawn.drained = true;
    redeliver_sends(&outbox, &withdrawn).await;
    assert!(outbox.pending().is_empty());
    redeliver_sends(&outbox, &Omp::new("omp-b")).await;
    assert!(withdrawn.prompts().is_empty());
}

fn seed_full_receiver(dir: &Dir, others: impl IntoIterator<Item = OutboxSend>) -> PathBuf {
    let file = dir.file("send-outbox.json");
    // All timestamps match. Only insertion order distinguishes the oldest sends.
    let initial: Vec<_> = others
        .into_iter()
        .chain((1..=SEND_OUTBOX_MAX as i64).map(send))
        .map(|entry| entry.to_json())
        .collect();
    std::fs::write(&file, serde_json::to_vec(&initial).unwrap()).unwrap();
    file
}

#[tokio::test]
async fn a_full_receiver_keeps_the_newest_sends_and_replays_them_once_in_order() {
    let dir = Dir::new();
    let limit = SEND_OUTBOX_MAX as i64;
    let mut remote = send(1);
    remote.device = Some("other".into());
    let mut neighbor = send(1);
    neighbor.session_path = "/s/other.jsonl".into();
    let file = seed_full_receiver(&dir, [remote.clone(), neighbor.clone()]);
    let load = || SendOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    let outbox = load();
    let path = "/s/kid.jsonl";
    assert!(outbox.try_keep(send(1)).is_err());
    assert_eq!(outbox.owed_to(path, None)[0], send(1));
    outbox.try_keep(send(limit + 1)).unwrap();
    assert_eq!(
        load().owed_to(path, None),
        (2..=limit + 1).map(send).collect::<Vec<_>>()
    );

    for n in limit + 2..=limit + 7 {
        outbox.try_keep(send(n)).unwrap();
    }
    let saved = load();
    assert_eq!(saved.pending(), outbox.pending());
    assert_eq!(saved.owed_to(path, Some("other")), [remote]);
    assert_eq!(saved.owed_to("/s/other.jsonl", None), [neighbor]);
    let expected: Vec<_> = (8..=limit + 7).map(send).collect();
    assert_eq!(saved.owed_to(path, None), expected);
    let omp = Omp::new("new");
    assert!(deliver_owed(&saved, &omp, path, None).await);
    assert!(deliver_owed(&load(), &omp, path, None).await);
    assert_eq!(
        omp.prompts(),
        expected
            .into_iter()
            .map(|entry| entry.mark)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_failed_commit_at_capacity_preserves_the_oldest_pending_send() {
    let dir = Dir::new();
    let file = seed_full_receiver(&dir, []);
    let limit = SEND_OUTBOX_MAX as i64;
    let outbox = SendOutbox::with_clock(Some(file.clone()), fixed(2_000.0));
    let before = outbox.pending();
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    assert!(outbox.try_keep(send(limit + 1)).is_err());
    assert_eq!(outbox.pending(), before);
}

#[tokio::test]
async fn a_refusal_blocks_later_prompts_but_not_their_journal_receipts() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    let limit = SEND_OUTBOX_MAX as i64;
    for n in 1..=limit {
        outbox.try_keep(send(n)).unwrap();
    }
    let mut omp = Omp::new("omp");
    omp.refuse = true;
    omp.journal.lock().unwrap().push(send(2).mark);
    assert!(!deliver_owed(&outbox, &omp, "/s/kid.jsonl", None).await);
    assert_eq!(omp.prompts(), [send(1).mark]);
    // The receipt freed a slot, so the oldest unconfirmed message must survive.
    outbox.try_keep(send(limit + 1)).unwrap();
    let expected: Vec<_> = (1..=limit + 1).filter(|&n| n != 2).map(send).collect();
    assert_eq!(outbox.pending(), expected);
}

#[tokio::test]
async fn the_order_is_kept_while_an_earlier_message_cannot_be_handed_over() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    for n in [2, 3] {
        outbox.keep(send(n));
        outbox.handed(&send(n), "omp-a");
    }
    let mut refusing = Omp::new("omp-b");
    refusing.refuse = true;
    assert!(!deliver_owed(&outbox, &refusing, "/s/kid.jsonl", None).await);
    assert_eq!(refusing.prompts(), ["[momo dispatch d2:"]);
    let taking = Omp::new("omp-b");
    assert!(deliver_owed(&outbox, &taking, "/s/kid.jsonl", None).await);
    assert_eq!(
        taking.prompts(),
        ["[momo dispatch d2:", "[momo dispatch d3:"]
    );
}

#[tokio::test]
async fn it_waits_without_a_tab_or_an_answering_bridge_and_looks_up_a_device_by_it() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    let mut entry = send(2);
    entry.device = Some("dev-1".into());
    entry.instance = Some("omp-a".into());
    outbox.keep(entry);
    let mut none = Omp::new("omp-b");
    none.tab = None;
    redeliver_sends(&outbox, &none).await;
    let mut mute = Omp::new("omp-b");
    mute.mute = true;
    redeliver_sends(&outbox, &mute).await;
    assert_eq!(
        *none.looked.lock().unwrap(),
        [("/s/kid.jsonl".to_owned(), Some("dev-1".to_owned()))]
    );
    assert!(none.prompts().is_empty() && mute.prompts().is_empty());
    assert_eq!(outbox.pending().len(), 1);
}

#[test]
fn a_dispatch_is_numbered_past_the_one_still_owed_and_a_resend_is_recognized() {
    let outbox = SendOutbox::with_clock(None, fixed(2_000.0));
    outbox.keep(send(4));
    let mut other = send(1);
    other.mark = "[momo request m-1]".into();
    other.dispatch = None;
    other.session_path = "/s/other.jsonl".into();
    outbox.keep(other);
    assert_eq!(outbox.last_dispatch("/s/kid.jsonl", None), 4);
    assert_eq!(outbox.last_dispatch("/s/kid.jsonl", Some("dev-1")), 0);
    let joined = outbox.waiting("/s/boss.jsonl", "/s/kid.jsonl", None, "do part 4", "");
    assert_eq!(joined.map(|entry| entry.dispatch), Some(Some(4)));
    assert!(
        outbox
            .waiting("/s/else.jsonl", "/s/kid.jsonl", None, "do part 4", "")
            .is_none()
    );
}

// ---- limits the capture checks too, kept as plain tests so a failure names them ----

#[test]
fn only_acknowledged_calls_are_forgotten() {
    let (clock, now) = clock_at(0.0);
    let mut journal = CallJournal::with_clock(None, clock);
    let begin = |key: &str| CallBegin {
        key: key.into(),
        tool: "t".into(),
        caller_tab_id: "x".into(),
        intent: None,
        opened: None,
    };
    for key in ["old1\n\nc1", "old2\n\nc2"] {
        journal.begin(begin(key)).unwrap();
        journal
            .finish(
                key,
                CallResult {
                    text: "a".into(),
                    is_error: false,
                },
            )
            .unwrap();
    }
    journal.acknowledge("c1").unwrap();
    *now.lock().unwrap() = CALL_JOURNAL_TTL_MS + 10.0;
    journal.begin(begin("new")).unwrap();
    assert!(journal.get("old1\n\nc1").is_none());
    assert!(journal.get("old2\n\nc2").is_some());
    assert!(CALL_JOURNAL_MAX > 0 && js_number(1.0) == json!(1));
}

// ---- bots and items ---------------------------------------------------------------------------------------------------

use super::bots::{BotRecord, Bots, slug, specialty_of};
use super::items::{ItemRecord, Items, parse_iso};

fn bot(id: &str, folder: &str) -> BotRecord {
    BotRecord {
        id: id.into(),
        name: format!("Bot {id}"),
        folder: folder.into(),
        stale_days: Some(7.0),
        ..BotRecord::default()
    }
}

#[test]
fn a_bot_s_first_chat_becomes_its_home_once_and_every_chat_joins_it() {
    let dir = Dir::new();
    let file = dir.file("bots.json");
    let mut bots = Bots::new(Some(file.clone()));
    bots.add(bot("b1", "/bots/ada"));
    assert!(!bots.observe("/elsewhere", "/s/x.jsonl"));
    assert!(bots.observe("/bots/ada", "/s/one.jsonl"));
    assert!(!bots.observe("/bots/ada", "/s/one.jsonl"));
    assert!(bots.observe("/bots/ada", "/s/two.jsonl"));
    let again = Bots::new(Some(file));
    let read = again.find("b1").unwrap();
    assert_eq!(read.home.as_deref(), Some("/s/one.jsonl"));
    assert_eq!(read.sessions, vec!["/s/one.jsonl", "/s/two.jsonl"]);
    assert_eq!(again.of_session("/s/two.jsonl").unwrap().id, "b1");
    assert_eq!(again.find("BOT B1").unwrap().id, "b1");
}

#[test]
fn a_paused_bot_holds_every_chat_of_it() {
    let mut bots = Bots::new(None);
    bots.add(bot("b1", "/bots/ada"));
    bots.add(bot("b2", "/bots/bo"));
    bots.observe("/bots/ada", "/s/one.jsonl");
    bots.observe("/bots/bo", "/s/two.jsonl");
    assert!(bots.paused_sessions().is_empty());
    bots.change("b1", |bot| bot.paused = true);
    let held = bots.paused_sessions();
    assert!(!held.is_empty() && held.iter().all(|session| session == "/s/one.jsonl"));
    assert!(bots.remove("b1").unwrap().is_some());
    assert!(bots.paused_sessions().is_empty());
}

#[test]
fn a_bot_s_folder_name_and_specialty() {
    assert_eq!(slug("  Ada's  Helper!! "), "Ada-s-Helper");
    assert_eq!(slug("!!!"), "bot");
    assert_eq!(slug("한글 봇"), "한글-봇");
    let soul = "# Ada\n\nI keep the release   notes\nin order.\n\nNever push.";
    assert_eq!(
        specialty_of(soul).as_deref(),
        Some("I keep the release notes in order.")
    );
    assert_eq!(specialty_of("# only\n## headings\n"), None);
    let long = "x".repeat(300);
    let cut = specialty_of(&long).unwrap();
    assert_eq!(cut.chars().count(), 120);
    assert!(cut.ends_with('…'));
}

#[test]
fn items_keep_closed_rows_and_history_outside_the_v1_window_across_reload() {
    let dir = Dir::new();
    let file = dir.file("items.json");
    let mut items = Items::new(Some(file.clone())).unwrap();
    let item = |id: &str, bot: &str, number: u32| ItemRecord {
        id: id.into(),
        bot: bot.into(),
        number,
        session: "/s/one.jsonl".into(),
        title: id.into(),
        status: "planned".into(),
        ..ItemRecord::default()
    };
    items.new_board("b1");
    assert_eq!(items.next_number("b1"), 1);
    assert_eq!(items.add(item("i1", "b1", 0)).unwrap().number, 1);
    items.new_board("b1");
    assert_eq!(items.add(item("i2", "b1", 0)).unwrap().number, 2);
    assert_eq!(items.add(item("i3", "b2", 0)).unwrap().number, 1);
    assert_eq!(items.next_number("b1"), 3);
    assert!(items.write_address("b2", "#1").is_err(), "legacy board");
    assert_eq!(items.write_address("b2", "i3").unwrap().number, 1);
    assert_eq!(items.find("b1", "#2").unwrap().unwrap().id, "i2");
    assert_eq!(items.find("b2", "1").unwrap().unwrap().id, "i3");
    assert_eq!(items.find("b1", "i1").unwrap().unwrap().number, 1);
    assert!(items.find("b2", "#2").unwrap().is_none());
    items
        .change("i1", |item| {
            item.status = "done".into();
            item.closed = Some(1_000.0);
        })
        .unwrap();
    let week = 7.0 * 24.0 * 60.0 * 60_000.0;
    assert_eq!(items.visible(1_000.0 + week - 1.0).count(), 3);
    let day_eight = 1_000.0 + week;
    assert_eq!(items.visible(day_eight).count(), 2);
    // Save another item after the closed row has aged out of the API.
    items
        .change("i2", |item| {
            for _ in 0..50 {
                item.event("x", "bot", "commented", None);
            }
        })
        .unwrap();
    items
        .change("i2", |item| {
            item.event("y", "owner", "commented", Some("next"));
        })
        .unwrap();
    drop(items);
    {
        let db = rusqlite::Connection::open(file.with_extension("sqlite3")).unwrap();
        let history: (i64, i64) = db
            .query_row(
                "SELECT count(*), min(id) FROM item_event WHERE item = 'i2'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(history, (51, 1));
    }
    let mut items = Items::new(Some(file)).unwrap();
    assert_eq!(items.get("i1").unwrap().status, "done");
    let shown = items.v1(day_eight);
    assert_eq!(
        shown.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["i2", "i3"]
    );
    assert_eq!(
        shown[0].events.iter().map(|e| e.id).collect::<Vec<_>>(),
        (2..=51).collect::<Vec<_>>()
    );
    assert_eq!(items.add(item("i4", "b1", 0)).unwrap().number, 3);
    assert_eq!(items.write_address("b1", "#3").unwrap().id, "i4");
    assert!(items.write_address("b1", "#99").is_err());
    items.remove_bot("b1").unwrap();
    assert_eq!(items.visible(0.0).count(), 1);
}

#[test]
fn an_item_snoozed_until_a_time_is_hidden_until_then() {
    let at = parse_iso("2026-11-25T09:00:00Z").unwrap();
    assert_eq!(parse_iso("2026-11-25T18:00:00+09:00"), Some(at));
    assert_eq!(parse_iso("2026-11-25"), Some(at - 9.0 * 3_600_000.0));
    assert_eq!(parse_iso("tomorrow"), None);
    let item = ItemRecord {
        status: "working".into(),
        snoozed_until: Some("2026-11-25T09:00:00Z".into()),
        ..ItemRecord::default()
    };
    assert!(item.snoozed(at - 1.0));
    assert!(!item.snoozed(at));
    // A closed item is never snoozed.
    let done = ItemRecord {
        status: "done".into(),
        ..item
    };
    assert!(!done.snoozed(at - 1.0));
}

#[test]
fn item_events_are_numbered_across_items_and_a_new_question_names_its_ask() {
    let dir = Dir::new();
    let file = dir.file("items.json");
    // A file from before events had ids: each gets one as it loads, in order.
    std::fs::write(
        &file,
        r#"[{"id":"i1","bot":"b1","number":1,"session":"/s","title":"A","status":"planned","events":[{"at":"x","actor":"bot","kind":"made"},{"at":"y","actor":"bot","kind":"edited"}]}]"#,
    )
    .unwrap();
    let mut items = Items::new(Some(file.clone())).unwrap();
    let ids: Vec<u64> = items
        .get("i1")
        .unwrap()
        .events
        .iter()
        .map(|event| event.id)
        .collect();
    assert_eq!(ids, [1, 2]);
    let changed = items
        .change("i1", |item| {
            item.event("z", "bot", "asked", Some("Which?"));
            item.event("z", "bot", "status", Some("needs_you"));
            item.question = Some(super::items::ItemQuestion {
                text: "Which?".into(),
                ..Default::default()
            });
        })
        .unwrap()
        .unwrap();
    assert_eq!(changed.events.last().unwrap().id, 4);
    assert_eq!(changed.question.unwrap().id, 3, "the ask's own event");
    assert_eq!(items.newest_event("b1", 0.0), 4);
    drop(items);
    assert_eq!(Items::new(Some(file)).unwrap().newest_event("b1", 0.0), 4);
}

#[test]
fn a_redelivery_pass_skips_a_held_receiver() {
    struct Held {
        sent: Mutex<Vec<String>>,
    }
    impl RedeliverDeps for Held {
        fn tab_of(&self, _session_path: &str, _device: Option<&str>) -> Option<String> {
            Some("tab".into())
        }
        fn held(&self, session_path: &str, _device: Option<&str>) -> bool {
            session_path == "/s/bot.jsonl"
        }
        async fn send(&self, _tab_id: &str, mail: &OutboxMail) -> Option<MailAnswer> {
            self.sent.lock().unwrap().push(mail.id.clone());
            Some(MailAnswer {
                duplicate: true,
                journaled: true,
            })
        }
    }
    // A clock beside the mail's time, so the outbox's three-day expiry keeps both.
    let outbox = MailOutbox::with_clock(None, fixed(1.0));
    for (id, path) in [("m1", "/s/bot.jsonl"), ("m2", "/s/other.jsonl")] {
        outbox.keep(OutboxMail {
            id: id.into(),
            session_path: path.into(),
            device: None,
            from: None,
            from_device: None,
            content: "c".into(),
            details: json!({ "id": id }),
            delivery: crate::agentctl::rules::mail::MailDelivery {
                trigger_turn: false,
                aside: false,
            },
            attachments: None,
            attachments_corrupt: false,
            at: 0.0,
        });
    }
    let deps = Held {
        sent: Mutex::default(),
    };
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(redeliver_mail(&outbox, &deps));
    assert_eq!(*deps.sent.lock().unwrap(), vec!["m2"]);
    assert_eq!(outbox.kept_for("/s/bot.jsonl").len(), 1);
    assert!(outbox.kept_for("/s/other.jsonl").is_empty());
}

#[test]
fn scoped_wakes_and_legacy_unmarked_wakes_are_never_replayed() {
    let dir = Dir::new();
    let file = dir.file("mail-outbox.json");
    let now = crate::clock::now_ms();
    // A routine's wake-up as `bc62ca08` kept it (`runtime/wake.rs` then): a bot's memory upkeep went through the outbox
    // like any routine's, with no `details.turnScope` and nothing else that tells it from another one.
    let legacy = |id: &str, title: &str| {
        json!({
            "id": id,
            "sessionPath": "/s/boss.jsonl",
            "content": "<momo-mail from=\"momo\">Review MEMORY.md.</momo-mail>",
            "details": {
                "id": id,
                "from": "momo",
                "fromTitle": title,
                "kind": "note",
                "label": "Note",
                "text": "Review MEMORY.md.",
            },
            "delivery": { "triggerTurn": true, "aside": true },
            "at": now,
        })
    };
    // Kept by this build: a report, a routine's wake-up marked as holding no scope, and a scoped one (never kept).
    let report = json!({
        "id": "r1",
        "sessionPath": "/s/boss.jsonl",
        "content": "Done",
        "details": { "id": "r1", "from": "kid", "kind": "done" },
        "delivery": { "triggerTurn": true, "aside": false },
        "at": now,
    });
    let mut marked = legacy("wake-run-2", "Weekly report");
    marked["details"]["wakeScope"] = json!("none");
    let mut scoped = legacy("wake-run-3", "Ada: memory upkeep");
    scoped["details"]["turnScope"] = json!("memory_upkeep");
    std::fs::write(
        &file,
        Value::Array(vec![
            legacy("wake-run-1", "Ada: memory upkeep"),
            legacy("wake-run-0", "Memory upkeep"),
            report.clone(),
            marked.clone(),
        ])
        .to_string(),
    )
    .unwrap();
    let outbox = MailOutbox::new(Some(file.clone()));
    // The legacy wake-ups are gone from the file as it is read, whichever routine they were.
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let ids = |list: &Value| -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["id"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(ids(&saved), vec!["r1", "wake-run-2"]);
    outbox.keep(mail_entry(&scoped));
    outbox.keep(mail_entry(&legacy("wake-run-4", "Ada: memory upkeep")));
    let pending: Vec<String> = outbox.pending().into_iter().map(|entry| entry.id).collect();
    assert_eq!(pending, vec!["r1", "wake-run-2"]);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(ids(&saved), vec!["r1", "wake-run-2"]);
}
