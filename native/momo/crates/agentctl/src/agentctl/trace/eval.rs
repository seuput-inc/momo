//! Offline probes of the native decision points. Only counts leave libtest.
use super::{Decision, DecisionTrace, Schedule};
use crate::agentctl::{
    journal::items::{EvidenceStatus, ItemRecord},
    journal::mail_outbox::{MAIL_OUTBOX_TTL_MS, MailOutbox, parse_entry},
    rules::mail::{MailKind, delivery_for},
    service::{
        host::{DeletedPath, HostState, Tombstones},
        text::transcript_ending,
        types::AgentMessage,
        work::capabilities::{Capabilities, Capability, CapabilityKind, CapabilityStatus},
    },
};
use crate::routines::runtime::sessions::Session;
use crate::schedules::FollowUp;
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
struct Suite {
    trace: DecisionTrace,
    // Successful decisions and opportunities. Error rates invert the first count in the reporter.
    scores: BTreeMap<&'static str, [usize; 2]>,
}

impl Suite {
    fn observe(&mut self, metric: &'static str, expected: bool, decision: Decision) {
        let actual = match decision {
            Decision::ToolSearch { hit } => hit,
            Decision::CompletionEvidence { accepted } => accepted,
            Decision::Turn { resume } => resume,
            Decision::Schedule { outcome } => outcome == Schedule::Fired,
            _ => unreachable!("bridge probe"),
        };
        self.trace.record(decision);
        let [correct, total] = self.scores.entry(metric).or_default();
        *correct += usize::from(actual == expected);
        *total += 1;
    }

    fn tools(&mut self) {
        // A fixed local catalog with overlapping descriptions. Never enumerate installed servers.
        let catalog = Capabilities(
            [
                ("momo_session_read", "read session messages"),
                ("momo_session_open", "open a worker session"),
                ("momo_sessions", "list active sessions"),
                ("momo_skill", "install and manage skills"),
                ("momo_recall", "search memory and journal"),
                ("momo_schedule", "schedule a reminder"),
            ]
            .into_iter()
            .map(|(name, when)| Capability {
                kind: CapabilityKind::MomoTool,
                name: name.into(),
                when: when.into(),
                status: CapabilityStatus::Ready,
                call_hint: name.into(),
                read_only: false,
            })
            .collect(),
        );
        for (query, target) in [
            ("세션 목록", "momo_sessions"),
            ("세션 messages 읽어줘", "momo_session_read"),
            ("스킬 설치", "momo_skill"),
            ("journal 검색", "momo_recall"),
            ("open worker", "momo_session_open"),
            ("schedule a reminder", "momo_schedule"),
        ] {
            let hit = catalog
                .find(query, 1)
                .first()
                .is_some_and(|c| c.name == target);
            self.observe("toolHit", true, Decision::ToolSearch { hit });
        }
        assert!(catalog.find("unrelated-quasar", 1).is_empty());
    }

    fn reports(&mut self) {
        for (kind, expected) in [
            (MailKind::Note, false),
            (MailKind::Progress, false),
            (MailKind::Done, true),
            (MailKind::Review, true),
            (MailKind::Question, true),
            (MailKind::Blocked, true),
        ] {
            self.observe(
                if expected {
                    "requiredTurn"
                } else {
                    "falseContinuation"
                },
                expected,
                Decision::Turn {
                    resume: delivery_for(kind).trigger_turn,
                },
            );
        }

        // A delivered terminal receipt must belong to the current assignment.
        let delivered = json!({"role":"toolResult","toolCallId":"a","content":"Delivered."});
        let done = json!({"kind":"done"});
        for (args, result, new_task, expected) in [
            (&done, delivered.clone(), false, true),
            (&json!({"kind":"review"}), delivered.clone(), false, true),
            (
                &done,
                json!({"role":"toolResult","toolCallId":"a","content":"Delivered.","isError":true}),
                false,
                false,
            ),
            (
                &done,
                json!({"role":"toolResult","toolCallId":"b","content":"Delivered."}),
                false,
                false,
            ),
            (
                &done,
                json!({"role":"toolResult","toolCallId":"a","content":"점검 중"}),
                false,
                false,
            ),
            (&done, delivered.clone(), true, false),
            (
                &json!({"kind":"done","to":"peer"}),
                delivered.clone(),
                false,
                false,
            ),
            (&json!({"kind":"blocked"}), delivered.clone(), false, false),
        ] {
            let mut messages: Vec<AgentMessage> = serde_json::from_value(json!([
                {"role":"user","content":"검증 결과를 보고해 주세요"},
                {"role":"assistant","content":[{"type":"toolCall","id":"a","name":"momo_report","arguments":args}]},
                result
            ])).unwrap();
            if new_task {
                messages.push(
                    serde_json::from_value(json!({"role":"user","content":"Check again"})).unwrap(),
                );
            }
            self.observe(
                if expected {
                    "validEvidence"
                } else {
                    "falsePass"
                },
                expected,
                Decision::CompletionEvidence {
                    accepted: transcript_ending(&messages).delivered,
                },
            );
        }
    }

    fn item_evidence(&mut self) {
        let mut item = ItemRecord {
            id: "task".into(),
            title: "검증".into(),
            done_means: Some("tests pass".into()),
            ..Default::default()
        };
        item.evidence.push(
            serde_json::from_value(json!({
                "report":"receipt", "source":"worker", "command":"cargo test",
                "status":"passed", "generation":0, "doneMeans":item.done_means,
                "fingerprint":item.specification()
            }))
            .unwrap(),
        );
        let mut check = |expected, edit: fn(&mut ItemRecord)| {
            let mut current = item.clone();
            edit(&mut current);
            current.expire_evidence();
            self.observe(
                if expected {
                    "validEvidence"
                } else {
                    "falsePass"
                },
                expected,
                Decision::CompletionEvidence {
                    accepted: current.evidence[0].status == EvidenceStatus::Passed,
                },
            );
        };
        check(true, |_| {});
        check(false, |row| {
            row.work = Some(
                serde_json::from_value(json!({
                    "generation":1,"requestedBy":"owner","effectKey":"next"
                }))
                .unwrap(),
            );
        });
        check(false, |row| row.done_means = Some("추가 검증 필요".into()));
        check(false, |row| row.title = "Different task".into());
        check(false, |row| row.evidence[0].fingerprint = None);
    }

    fn follow_ups(&mut self) {
        let waiting = ItemRecord {
            id: "task".into(),
            bot: "bot".into(),
            session: "/chat".into(),
            status: "waiting".into(),
            ..Default::default()
        };
        let link = FollowUp::bind(&waiting);
        for (status, revision, session, expected) in [
            ("waiting", 0, "/chat", true),
            ("done", 0, "/chat", false),
            ("canceled", 0, "/chat", false),
            ("waiting", 1, "/chat", false),
            ("waiting", 0, "/other", false),
        ] {
            let mut current = waiting.clone();
            current.status = status.into();
            current.version += revision;
            let outcome = if link.current(&current, session, 1_000.) {
                Schedule::Fired
            } else {
                Schedule::RevalidationFailed
            };
            self.observe(
                if expected {
                    "requiredTurn"
                } else {
                    "falseContinuation"
                },
                expected,
                Decision::Schedule { outcome },
            );
        }
    }

    fn notices(&mut self) {
        let host = HostState {
            deleted: Tombstones::of_entries(vec![DeletedPath {
                path: "/gone.jsonl".into(),
                device: None,
                at: 1.,
            }]),
            ..Default::default()
        };
        for (path, title, skip, metric) in [
            (
                "/active.jsonl",
                "배포",
                Schedule::Duplicate,
                "duplicateNotices",
            ),
            (
                "/gone.jsonl",
                "Deleted",
                Schedule::Deleted,
                "deletedNotices",
            ),
        ] {
            let mut session = Session::new(&json!({"events":["done"]}));
            for attempt in 0..2 {
                let activity = serde_json::from_value(json!({
                    "type":"idle","tabId":"t","outcome":{"stopReason":"stop"}
                }))
                .unwrap();
                let tab = host.deleted_at_path(path, None).is_none().then(|| {
                    serde_json::from_value(json!({"sessionFile":path,"title":title,"cwd":"/repo"}))
                        .unwrap()
                });
                let fired = session.notice(activity, tab, None).is_some();
                let expected = path == "/active.jsonl" && attempt == 0;
                self.observe(
                    if expected { "liveNotices" } else { metric },
                    expected,
                    Decision::Schedule {
                        outcome: if fired { Schedule::Fired } else { skip },
                    },
                );
            }
        }

        // Revalidate routine wake-ups at the actual outbox TTL, with no backing file.
        for (age, expected) in [
            (0., true),
            (MAIL_OUTBOX_TTL_MS, true),
            (MAIL_OUTBOX_TTL_MS + 1., false),
        ] {
            let outbox = MailOutbox::with_clock(None, Arc::new(move || 1. + age));
            outbox.keep(
                parse_entry(&json!({
                    "id":"wake-1","sessionPath":"/active.jsonl","content":"예약 알림","at":1,
                    "details":{"id":"wake-1","from":"momo","wakeScope":"none"},
                    "delivery":{"triggerTurn":true}
                }))
                .unwrap(),
            );
            let outcome = if outbox.pending().is_empty() {
                Schedule::Expired
            } else {
                Schedule::Fired
            };
            self.observe(
                if expected {
                    "liveNotices"
                } else {
                    "expiredNotices"
                },
                expected,
                Decision::Schedule { outcome },
            );
        }
    }
}

#[test]
fn offline_decisions() {
    let mut suite = Suite::default();
    suite.tools();
    suite.reports();
    suite.item_evidence();
    suite.follow_ups();
    suite.notices();
    println!(
        "MOMO_BOT_EVAL {}",
        serde_json::to_string(&suite.scores).unwrap()
    );
    for (metric, [correct, total]) in suite.scores {
        assert_eq!(correct, total, "{metric}");
    }
}
