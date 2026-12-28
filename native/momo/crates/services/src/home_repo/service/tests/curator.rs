use super::*;
use crate::home_repo::LearningOutcome;
use crate::home_repo::curator::{
    Assistance, Candidate, DocumentEdit, Election, Kind, Lease, Phase, Proposal, RefactorAdvice,
    RefactorPair,
};
use momo_base::clock::wall_ms;
use std::sync::atomic::AtomicU64;

fn proposal() -> Submission {
    Submission {
        proposal: Proposal {
            kind: Kind::Correction,
            title: "Preserve existing work".into(),
            problem: "Writes can race edits".into(),
            resolution: "Check the expected revision".into(),
            applies_to: vec!["git".into(), "synchronization".into()],
            evidence: vec!["Regression passed".into()],
            suggested_links: vec!["index.md".into()],
        },
        source: "owner".into(),
        proof: "test-result".into(),
    }
}

type Advisor = Box<dyn FnOnce() -> Option<Assistance> + Send>;
type RefactorAdvisor = Box<dyn FnOnce(&[RefactorPair]) -> Result<RefactorAdvice> + Send>;

struct Quorum {
    active: Mutex<Option<String>>,
    advance: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    candidates: Mutex<Vec<Candidate>>,
    prepared: AtomicUsize,
    advisor: Mutex<Option<Advisor>>,
    refactor_advisor: Mutex<Option<RefactorAdvisor>>,
    idle_ms: AtomicU64,
    acknowledged: AtomicUsize,
    term: AtomicUsize,
    valid: AtomicBool,
    majority: AtomicBool,
    lose_on_push: AtomicBool,
    lose_ack: AtomicBool,
    refused: Mutex<Option<(String, Error)>>,
    edits: Mutex<Vec<DocumentEdit>>,
}
impl Quorum {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            active: Mutex::default(),
            advance: Mutex::default(),
            candidates: Mutex::default(),
            prepared: 0.into(),
            advisor: Mutex::default(),
            refactor_advisor: Mutex::default(),
            idle_ms: 0.into(),
            acknowledged: 0.into(),
            term: 0.into(),
            valid: true.into(),
            majority: true.into(),
            lose_on_push: false.into(),
            lose_ack: false.into(),
            refused: Mutex::default(),
            edits: Mutex::new(vec![DocumentEdit {
                path: "lessons/races.md".into(),
                expected_blob: None,
                markdown: "# Check the revision\n\nSee [index](../index.md).\n".into(),
            }]),
        })
    }
}
impl CuratorPort for Quorum {
    fn candidates(&self, _: &Election) -> Result<Vec<Candidate>> {
        Ok(self.candidates.relock().clone())
    }
    fn acquire(&self, election: &Election) -> Result<Lease> {
        let mut active = self.active.relock();
        if active.is_some() {
            return Err(Error::CuratorBusy);
        }
        let generation = self.term.fetch_add(1, Ordering::AcqRel) as u64 + 1;
        let token = format!("term-{generation}");
        *active = Some(token.clone());
        let members = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        let votes = if self.majority.load(Ordering::Acquire) {
            members.clone()
        } else {
            vec![election.device.clone()]
        };
        Ok(Lease {
            binding: election.binding.clone(),
            device: election.device.clone(),
            head: election.head.clone(),
            expires_at: wall_ms() + 120_000,
            generation,
            token,
            members,
            votes,
        })
    }
    fn reserve(&self, lease: &Lease, election: &Election, oid: &str) -> Result<()> {
        if self.active.relock().as_ref() != Some(&lease.token) {
            return Err(Error::CuratorBusy);
        }
        if let Some(advance) = self.advance.relock().take() {
            advance();
        }
        self.candidates.relock().push(Candidate {
            binding: election.binding.clone(),
            keys: election.keys.clone(),
            oid: oid.into(),
        });
        Ok(())
    }
    fn current(&self, lease: &Lease, _: &Election, phase: Phase) -> bool {
        self.active.relock().as_ref() == Some(&lease.token)
            && !(phase == Phase::Publish && self.lose_on_push.load(Ordering::Acquire))
    }
    fn evidence_valid(&self, submission: &Submission) -> bool {
        self.valid.load(Ordering::Acquire) && submission.proof != "expired"
    }
    fn model(&self) -> Option<String> {
        (self.advisor.relock().is_some() || self.refactor_advisor.relock().is_some())
            .then(|| "Selected".into())
    }
    fn idle_ms(&self) -> u64 {
        self.idle_ms.load(Ordering::Acquire)
    }
    fn advise_refactor(&self, _: &Lease, pairs: &[RefactorPair]) -> Result<RefactorAdvice> {
        let advise = self
            .refactor_advisor
            .relock()
            .take()
            .expect("no empty-pool inference");
        advise(pairs)
    }
    fn assist(&self, _: &Lease, _: &[Submission]) -> Result<Assistance> {
        let advise = self
            .advisor
            .relock()
            .take()
            .expect("no empty-pool inference");
        advise().ok_or(Error::Offline)
    }
    fn prepare(&self, _: &Lease, proposals: &[Submission]) -> Result<Vec<DocumentEdit>> {
        self.prepared.fetch_add(1, Ordering::AcqRel);
        if let Some((title, error)) = self.refused.relock().as_ref()
            && proposals.iter().any(|p| p.proposal.title == *title)
        {
            return Err(error.clone());
        }
        Ok(self.edits.relock().clone())
    }
    fn release(&self, lease: &Lease) {
        let mut active = self.active.relock();
        if active.as_ref() == Some(&lease.token) {
            active.take();
        }
    }
    fn published(&self, _: &str, _: &[String], _: &str) -> Result<()> {
        if self.lose_ack.load(Ordering::Acquire) {
            return Err(Error::Offline);
        }
        self.acknowledged.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

mod hybrid;
mod refactor;

async fn curate(home: &Arc<HomeRepo>) -> Result<Value> {
    manage(home, json!({"op":"runCurator"})).await
}
async fn submit(home: &Arc<HomeRepo>) -> String {
    home.propose(proposal(), Arc::new(|| true)).await.unwrap()
}

async fn submit_titled(home: &Arc<HomeRepo>, title: &str) -> String {
    let mut entry = proposal();
    entry.proposal.title = title.into();
    home.propose(entry, Arc::new(|| true)).await.unwrap()
}

fn lesson(n: usize) -> Submission {
    let mut item = proposal();
    item.proposal.kind = Kind::Lesson;
    item.proposal.title = format!("Verified lesson {n}");
    item
}

fn promoted(home: &HomeRepo, key: &str) -> bool {
    home.binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .get::<bool>(&format!("curator.priority.{key}"))
        .unwrap()
        .unwrap_or(false)
}

#[tokio::test]
async fn home_learning_peer_reads_batch_titles_and_documents_from_plain_git() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    port.edits.relock().push(DocumentEdit {
        path: "decisions/정렬 기준.md".into(),
        expected_blob: None,
        markdown: "# 정렬 기준\n\nUse stable keys for tied timestamps.\n".into(),
    });
    home.register_curator(port.clone()).unwrap();
    for (kind, title, project) in [
        (
            Kind::Decision,
            "같은 시각에는 고유 키로 정렬",
            "example/search",
        ),
        (
            Kind::Reference,
            "Stable cursors across restarts",
            "example/stream",
        ),
    ] {
        let mut item = proposal();
        item.proposal.kind = kind;
        item.proposal.title = title.into();
        item.proposal.applies_to = vec![format!("project/{project}")];
        home.propose(item, Arc::new(|| true)).await.unwrap();
    }
    *port.advisor.relock() = Some(Box::new(|| panic!("cross-project adviser")));
    curate(&home).await.unwrap();
    let body = remote.server(&["log", "-1", "--format=%B"]);
    for expected in [
        "같은 시각에는 고유 키로 정렬",
        "Stable cursors across restarts",
        "example/search",
        "example/stream",
        "Decision",
        "Reference",
    ] {
        assert!(body.contains(expected), "{body}");
    }
    for private in [
        "test-result",
        "owner",
        "Integrate verified knowledge",
        "Momo",
    ] {
        assert!(!body.contains(private), "{body}");
    }
    let peer = remote.connected("b").await;
    assert_eq!(
        read(&peer, json!({"op":"learning"})).await.unwrap()["receipts"],
        json!([])
    );
    let history = read(&peer, json!({"op":"history","limit":1}))
        .await
        .unwrap();
    assert_eq!(history["nextOffset"], 1);
    let first = &history["commits"][0];
    assert_eq!(first["subject"], body.lines().next().unwrap());
    assert_eq!(
        first["documents"],
        json!(["decisions/정렬 기준.md", "lessons/races.md"])
    );
    let facts = first["knowledge"].as_array().unwrap();
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0]["title"], first["subject"]);
    assert!(facts.contains(
        &json!({"kind":"decision","title":"같은 시각에는 고유 키로 정렬",
        "sourceProject":"example/search"})
    ));
    assert!(facts.contains(
        &json!({"kind":"reference","title":"Stable cursors across restarts",
        "sourceProject":"example/stream"})
    ));
    let file = read(&peer, json!({"op":"history","path":"lessons/races.md"}))
        .await
        .unwrap();
    assert_eq!(file["commits"][0], *first);
    let older = read(&peer, json!({"op":"history","offset":1}))
        .await
        .unwrap();
    assert_eq!(older["truncated"], false);
    assert!(older["commits"][0].get("knowledge").is_none());
    assert_ne!(older["commits"][0]["oid"], first["oid"]);
    let all = read(&peer, json!({"op":"history"})).await.unwrap();
    assert_eq!(all["commits"][0], *first);
    assert_eq!(all["commits"][1], older["commits"][0]);
}

#[tokio::test]
async fn home_learning_pages_past_the_server_limit_without_skips() {
    let remote = Remote::new();
    let home = remote.connected("reader").await;
    let binding = home.binding().unwrap();
    let head = remote.tip();
    let server = remote.dir.path().join("server.git");
    tokio::task::spawn_blocking(move || {
        // Build an isolated 101-commit history in one Git invocation.
        let mut stream = String::new();
        for i in 1..=101 {
            let change = format!("Change {i}");
            let subject = match i {
                100 => "Customer details",
                99 => "Example api_key=fixture-token",
                _ => &change,
            };
            stream.push_str(&format!(
                "commit refs/heads/main\ncommitter Fixture <fixture@localhost> {} +0000\ndata {}\n{subject}\n",
                1_700_000_000 + i, subject.len()
            ));
            if i == 1 {
                stream.push_str(&format!("from {head}\n"));
            }
            stream.push_str(&format!(
                "M 100644 inline index.md\ndata {}\n{change}\n\n", change.len()
            ));
        }
        let result = binding.git.raw_at(&server, &["fast-import", "--quiet"], Some(stream.as_bytes())).unwrap();
        assert_eq!(result.code, 0, "{}", result.stderr);
        let local = binding.local.relock();
        for i in 1..=101 {
            local.inbox.quarantine(&format!("redacted-{i}"), Kind::Lesson, "secret_detected").unwrap();
        }
    }).await.unwrap();
    sync(&home).await.unwrap();
    for (op, field, left) in [("history", "commits", 2), ("learning", "receipts", 1)] {
        let first = read(&home, json!({"op":op,"limit":200})).await.unwrap();
        assert_eq!(first[field].as_array().unwrap().len(), 100);
        assert_eq!(first["truncated"], true);
        assert_eq!(first["nextOffset"], 100);
        let last = read(&home, json!({"op":op,"limit":200,"offset":100}))
            .await
            .unwrap();
        assert_eq!(last[field].as_array().unwrap().len(), left);
        assert_eq!(last["truncated"], false);
        assert!(last.get("nextOffset").is_none());
        if op == "history" {
            assert_eq!(first[field][0]["subject"], "Change 101");
            assert_eq!(first[field][1]["subject"], "[redacted]");
            assert_eq!(first[field][2]["subject"], "[redacted]");
            assert_eq!(first[field][2]["documents"], json!(["index.md"]));
            assert!(!first.to_string().contains("fixture-token"));
            assert_eq!(first[field][3]["subject"], "Change 98");
            assert_eq!(
                remote.server(&["log", "-1", "--format=%s", "HEAD^"]),
                "Customer details"
            );
            assert_eq!(first[field][99]["subject"], "Change 2");
            assert_eq!(last[field][0]["subject"], "Change 1");
            assert_eq!(first[field][99]["documents"], json!(["index.md"]));
        }
    }
}

#[tokio::test]
async fn home_learning_refusal_cannot_preserve_access_when_the_remote_became_public() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    let at_push = remote.clone();
    *port.advance.relock() = Some(Box::new(move || {
        // The pre-push check still sees a private destination. The next
        // identity read must fence off the refused publication.
        let before = at_push.calls.load(Ordering::Acquire);
        at_push.switch_on.store(before + 2, Ordering::Release);
    }));
    home.register_curator(port).unwrap();
    let head = remote.tip();
    remote.server(&["config", "receive.maxInputSize", "1"]);
    submit(&home).await;
    assert_eq!(curate(&home).await, Err(Error::Forbidden));
    assert!(remote.public.load(Ordering::Acquire));
    assert!(!home.verified());
    assert_eq!(remote.tip(), head);
    assert_eq!(
        home.propose(lesson(2), Arc::new(|| true)).await,
        Err(Error::Forbidden)
    );
}

#[tokio::test]
async fn home_learning_recovers_a_refused_push_with_a_fresh_vote_and_no_false_undo() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let head = remote.tip();
    // Only the fixture's bare server rejects the first pack. The owner,
    // visibility and destination stay valid and HEAD remains unchanged.
    remote.server(&["config", "receive.maxInputSize", "1"]);
    submit(&home).await;
    assert_eq!(curate(&home).await.unwrap_err(), Error::RemoteRejected);
    assert_eq!(remote.tip(), head);
    assert!(home.verified());
    let queue = read(&home, json!({"op":"inbox"})).await.unwrap();
    assert_eq!(queue["receipts"][0]["reason"], "remote_rejected");
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["summary"]["failed"], 1);
    assert_eq!(history["summary"]["pending"], 1);
    assert_eq!(history["summary"]["published"], 0);
    remote.server(&["config", "--unset", "receive.maxInputSize"]);
    curate(&home).await.unwrap();
    assert_ne!(remote.tip(), head);
    assert_eq!(port.term.load(Ordering::Acquire), 2);
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["summary"]["published"], 1);
    assert_eq!(history["summary"]["pending"], 0);
    assert!(history["receipts"][0].get("reason").is_none());
    let tip = remote.tip();
    // A different proposal that generates identical Markdown has no commit
    // of its own. Undo must never be offered against the preceding commit.
    let mut duplicate = lesson(2);
    duplicate.proposal.title = "Equivalent advice".into();
    home.propose(duplicate, Arc::new(|| true)).await.unwrap();
    let mut same = port.edits.relock()[0].clone();
    same.expected_blob = Some(firewall::blob(same.markdown.as_bytes()));
    *port.edits.relock() = vec![same];
    curate(&home).await.unwrap();
    assert_eq!(remote.tip(), tip);
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["summary"]["duplicates"], 1, "{history}");
    assert_eq!(history["summary"]["published"], 1);
    assert!(
        history["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["reason"] == "duplicate"
                && row["commit"].is_null()
                && row.get("documents").is_none())
    );
}

#[tokio::test]
async fn home_learning_summary_counts_receipts_and_records_only_changed_documents() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let mut entry = lesson(1);
    entry
        .proposal
        .applies_to
        .push("project/example/project".into());
    entry.proof =
        json!({"proof":{"checks":{"tag":"test-private-tag","runs":["unit"]}}}).to_string();
    let now = wall_ms();
    let submit = || home.propose(entry.clone(), Arc::new(|| true));
    assert_eq!(submit().await.unwrap(), submit().await.unwrap());
    let before = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(before["summary"]["pending"], 1, "{before}");
    assert_eq!(before["summary"]["duplicates"], 1);
    assert_eq!(before["summary"]["published"], 0);
    assert!(before["summary"]["since"].as_u64().unwrap() >= now.saturating_sub(12 * 3600 * 1000));
    curate(&home).await.unwrap();
    home.record_learning(
        &home.active_binding().unwrap(),
        LearningOutcome::NotSubmitted,
    );
    drop(home);
    let home = remote.restarted("a").await;
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    let receipt = &history["receipts"][0];
    assert_eq!(receipt["documents"], json!(["lessons/races.md"]));
    assert_eq!(receipt["sourceProject"], "example/project");
    assert_eq!(receipt["evidenceKind"], "check");
    assert_eq!(receipt["verifiedCount"], 1);
    assert_eq!(history["summary"]["published"], 1, "{history}");
    assert_eq!(history["summary"]["duplicates"], 1);
    assert_eq!(history["summary"]["notSubmitted"], 1);
    assert_eq!(history["summary"]["pending"], 0);
    assert!(!history.to_string().contains("test-private-tag"));
    assert!(
        home.binding()
            .unwrap()
            .snapshot()
            .unwrap()
            .get("summary")
            .is_none()
    );
}

#[tokio::test]
async fn a_gap_resolution_promotes_one_existing_proposal_and_survives_restart() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let access: Authority = Arc::new(|| true);
    let key = home.propose(lesson(1), access.clone()).await.unwrap();
    let created = read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["created"]
        .as_u64()
        .unwrap();
    {
        let binding = home.binding().unwrap();
        let local = binding.local.relock();
        let deadline = created + 10 * 60 * 1000;
        assert_eq!(
            local.inbox.remaining(deadline - 37).unwrap(),
            Some(Duration::from_millis(37))
        );
        assert_eq!(
            local.inbox.remaining(deadline).unwrap(),
            Some(Duration::ZERO)
        );
        assert!(!local.inbox.due().unwrap());
    }
    for _ in 0..2 {
        assert_eq!(
            home.propose_priority(lesson(1), access.clone(), true)
                .await
                .unwrap(),
            key
        );
    }
    assert!(promoted(&home, &key));
    assert!(home.binding().unwrap().local.relock().inbox.due().unwrap());
    drop(home);
    let home = remote.restarted("a").await;
    assert_eq!(
        home.propose_priority(lesson(2), access.clone(), true).await,
        Err(Error::Forbidden)
    );
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    assert!(promoted(&home, &key));
    let run = home.clone();
    let next = tokio::task::spawn_blocking(move || run.sync_background())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next, HomeRepo::POLL);
    assert_eq!(remote.count(), "2");
    assert_eq!(port.prepared.load(Ordering::Acquire), 1);
    assert!(!promoted(&home, &key));
    let snapshot = home.binding().unwrap().snapshot().unwrap();
    assert_eq!(
        home.propose_priority(lesson(1), access, true)
            .await
            .unwrap(),
        key
    );
    assert!(!promoted(&home, &key));
    assert_eq!(home.binding().unwrap().snapshot().unwrap(), snapshot);
}

#[tokio::test]
async fn three_lessons_trigger_a_batch_of_up_to_ten_and_a_late_priority_wins_a_slot() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    for i in 0..10 {
        let key = home.propose(lesson(i), Arc::new(|| true)).await.unwrap();
        // A repeated report must not bring the next run forward.
        if i == 1 {
            assert_eq!(
                home.propose(lesson(i), Arc::new(|| true)).await.unwrap(),
                key
            );
        }
        assert_eq!(
            home.binding().unwrap().local.relock().inbox.due().unwrap(),
            i >= 2
        );
    }
    let key = home
        .propose_priority(lesson(10), Arc::new(|| true), true)
        .await
        .unwrap();
    {
        let binding = home.binding().unwrap();
        let (queued, healed) = binding.local.relock().inbox.queued().unwrap();
        assert!(!healed);
        assert_eq!(queued.len(), 10);
        assert_eq!(queued[0].key().unwrap(), key);
    }
    let run = home.clone();
    let next = tokio::task::spawn_blocking(move || run.sync_background())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next, HomeRepo::POLL);
    assert_eq!(remote.count(), "2");
    assert_eq!(port.prepared.load(Ordering::Acquire), 1);
    assert_eq!(
        home.binding()
            .unwrap()
            .local
            .relock()
            .inbox
            .count()
            .unwrap(),
        1
    );
    assert!(!promoted(&home, &key));
    assert_eq!(
        read(&home, json!({"op":"learning"})).await.unwrap()["receipts"]
            .as_array()
            .unwrap()
            .len(),
        10
    );
}

#[tokio::test]
async fn a_manual_trigger_during_sync_joins_the_queue_and_retries_under_a_new_quorum() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let access: Authority = Arc::new(|| true);
    let key = home.propose(lesson(1), access.clone()).await.unwrap();
    let run = home.clone();
    tokio::task::spawn_blocking(move || {
        let binding = run.binding().unwrap();
        assert!(!binding.local.relock().inbox.due().unwrap());
        let busy = binding.flight.relock();
        for _ in 0..2 {
            assert_eq!(
                run.run(Channel::Manage, json!({"op":"runCurator"}), &access, None),
                Err(Error::CuratorBusy)
            );
        }
        assert!(binding.local.relock().inbox.due().unwrap());
        drop(busy);
        port.majority.store(false, Ordering::Release);
        assert_eq!(run.sync_background(), Err(Error::CuratorBusy));
        assert_eq!(port.prepared.load(Ordering::Acquire), 0);
        port.majority.store(true, Ordering::Release);
        assert_eq!(run.sync_background().unwrap(), HomeRepo::POLL);
        assert_eq!(port.prepared.load(Ordering::Acquire), 1);
    })
    .await
    .unwrap();
    assert!(!promoted(&home, &key));
    assert_eq!(remote.count(), "2");
    remote.public.store(true, Ordering::Release);
    assert_eq!(sync(&home).await, Err(Error::Forbidden));
    assert_eq!(
        home.propose_priority(lesson(2), Arc::new(|| true), true)
            .await,
        Err(Error::Forbidden)
    );
}

#[tokio::test]
async fn single_active_writer_records_oid_before_push_and_failover_deduplicates() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let b = remote.connected("b").await;
    let c = remote.connected("c").await;
    let first = submit(&a).await;
    let mut again = proposal();
    again.source = "different session".into();
    again.proposal.applies_to.reverse();
    assert_eq!(a.propose(again, Arc::new(|| true)).await.unwrap(), first);
    assert_eq!(submit(&b).await, first);
    assert_eq!(submit(&c).await, first);
    assert_eq!(curate(&a).await, Err(Error::CuratorBusy));
    assert_eq!(
        read(&a, json!({"op":"status"})).await.unwrap()["snapshot"]["pendingProposals"],
        1
    );
    let port = Quorum::new();
    for home in [&a, &b, &c] {
        home.register_curator(port.clone()).unwrap();
    }
    port.majority.store(false, Ordering::Release);
    assert_eq!(curate(&a).await, Err(Error::CuratorBusy));
    assert_eq!(port.prepared.load(Ordering::Acquire), 0);
    port.majority.store(true, Ordering::Release);
    port.lose_on_push.store(true, Ordering::Release);
    assert_eq!(curate(&a).await, Err(Error::CuratorBusy));
    assert_eq!(port.candidates.relock().len(), 1);
    assert_eq!(remote.count(), "1");
    assert!(port.active.relock().is_none());
    port.lose_on_push.store(false, Ordering::Release);
    port.lose_ack.store(true, Ordering::Release);
    let (one, two) = tokio::join!(curate(&a), curate(&b));
    assert!(one.is_ok() || two.is_ok(), "{one:?} {two:?}");
    assert_eq!(remote.count(), "2");
    assert_eq!(port.acknowledged.load(Ordering::Acquire), 0);
    let count = port.prepared.load(Ordering::Acquire);
    let accepted = remote.tip();
    assert_eq!(port.candidates.relock().last().unwrap().oid, accepted);
    drop(a);
    drop(b);
    port.lose_ack.store(false, Ordering::Release);
    curate(&c).await.unwrap();
    assert_eq!(port.prepared.load(Ordering::Acquire), count);
    assert_eq!(remote.count(), "2");
    assert_eq!(port.acknowledged.load(Ordering::Acquire), 1);
    assert_eq!(
        read(&c, json!({"op":"learning"})).await.unwrap()["receipts"][0]["commit"],
        accepted
    );
    assert_eq!(
        read(&c, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    assert!(!remote.server(&["log", "--format=%B"]).contains(&first));
    assert_eq!(
        remote.server(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
}

#[tokio::test]
async fn verified_corrections_apply_automatically_and_can_be_reverted() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let port = Quorum::new();
    a.register_curator(port).unwrap();
    submit(&a).await;
    assert!(a.binding().unwrap().local.relock().inbox.due().unwrap());
    let home = a.clone();
    tokio::task::spawn_blocking(move || {
        let job = SyncJob {
            access: &|| true,
            device: &home.device,
            port: home.port(),
            background: true,
        };
        home.binding().unwrap().sync(&job, &json!({"op":"sync"}))
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(remote.count(), "2");
    let oid = remote.tip();
    assert_eq!(
        read(&a, json!({"op":"learning"})).await.unwrap()["receipts"][0]["state"],
        "published"
    );
    manage(&a, json!({"op":"revert","oid":oid,"expectedHead":oid}))
        .await
        .unwrap();
    submit(&a).await;
    curate(&a).await.unwrap();
    assert_eq!(remote.count(), "3");
    assert!(
        !remote
            .server(&["ls-tree", "-r", "--name-only", "HEAD"])
            .contains("lessons/races.md")
    );
}

#[tokio::test]
async fn reject_bad_proof_and_never_replace_pinned_or_publish_sensitive_material() {
    let remote = Remote::new();
    let a = remote.connected("a").await;
    let text = "---\npinned: true\n---\n# Original\n";
    let blob = save(&a, "owner.md", None, text).await;
    sync(&a).await.unwrap();
    let head = remote.tip();
    let port = Quorum::new();
    a.register_curator(port.clone()).unwrap();
    let mut invalid = proposal();
    invalid.proposal.evidence.clear();
    assert_eq!(
        a.propose(invalid, Arc::new(|| true)).await,
        Err(Error::Forbidden)
    );
    assert_eq!(
        a.propose(proposal(), Arc::new(|| false)).await,
        Err(Error::Forbidden)
    );
    for detail in [
        "password: example",
        "/Users/example",
        r"C:\Users\Example Person",
    ] {
        let mut item = proposal();
        item.proposal.resolution = detail.into();
        assert_eq!(
            a.propose(item, Arc::new(|| true)).await,
            Err(Error::SecretDetected)
        );
    }
    assert_eq!(
        read(&a, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    submit(&a).await;
    *port.edits.relock() = vec![DocumentEdit {
        path: "owner.md".into(),
        expected_blob: Some(blob),
        markdown: "overwrite".into(),
    }];
    assert_eq!(
        curate(&a).await,
        Err(firewall::Reason::OwnerOnly.at("owner.md"))
    );
    assert_eq!(remote.tip(), head);
    assert_eq!(
        read(&a, json!({"op":"document","path":"owner.md"}))
            .await
            .unwrap()["markdown"],
        text
    );
    *port.edits.relock() = vec![DocumentEdit {
        path: "lessons/agents.md".into(),
        expected_blob: None,
        markdown: "Instructions".into(),
    }];
    submit_titled(&a, "Disallowed destination").await;
    assert_eq!(
        curate(&a).await,
        Err(firewall::Reason::OwnerOnly.at("lessons/agents.md"))
    );
    *port.edits.relock() = vec![DocumentEdit {
        path: "leak.md".into(),
        expected_blob: None,
        markdown: "https://editor:password@example.invalid/notes".into(),
    }];
    submit_titled(&a, "Sensitive content").await;
    assert_eq!(
        curate(&a).await,
        Err(firewall::Reason::Secret.at("leak.md"))
    );
    assert_eq!(remote.tip(), head);
    port.valid.store(false, Ordering::Release);
    submit_titled(&a, "Invalid proof").await;
    assert_eq!(curate(&a).await, Err(Error::Forbidden));
    let result = read(&a, json!({"op":"learning"})).await.unwrap();
    let receipts = result["receipts"].as_array().unwrap();
    // Three rejected inputs have only a redacted local receipt.
    assert_eq!(receipts.len(), 7);
    assert!(
        receipts
            .iter()
            .all(|r| r["state"] == "rejected" && r["commit"].is_null())
    );
    assert!(receipts.iter().any(|r| r["reason"] == "invalid_evidence"));
    assert!(receipts.iter().any(|r| r["reason"] == "secret_detected"));
    assert_eq!(
        read(&a, json!({"op":"status"})).await.unwrap()["snapshot"]["sync"],
        "clean"
    );
    assert!(port.candidates.relock().is_empty());
}

#[tokio::test]
async fn a_revoked_proof_at_the_last_fence_rejects_only_that_submission() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    let revoke = port.clone();
    *port.advance.relock() = Some(Box::new(move || {
        revoke.valid.store(false, Ordering::Release);
    }));
    assert_eq!(curate(&home).await, Err(Error::Forbidden));
    assert!(home.verified());
    assert_eq!(remote.count(), "1");
    let rejected = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(rejected["receipts"][0]["state"], "rejected");
    assert_eq!(rejected["receipts"][0]["reason"], "invalid_evidence");
    assert!(rejected["receipts"][0]["commit"].is_null());
    assert!(port.active.relock().is_none());
    port.valid.store(true, Ordering::Release);
    submit_titled(&home, "New proof").await;
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn new_evidence_reopens_an_expired_submission_but_never_a_safety_refusal() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let access: Authority = Arc::new(|| true);
    let original = proposal();
    let key = home
        .propose(original.clone(), access.clone())
        .await
        .unwrap();
    port.valid.store(false, Ordering::Release);
    assert_eq!(curate(&home).await, Err(Error::Forbidden));
    let mut next = original.clone();
    next.source = "another session".into();
    next.proposal.applies_to.reverse();
    assert_eq!(
        home.propose(next.clone(), access.clone()).await.unwrap(),
        key
    );
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    next.proof = "later pass".into();
    let stale = home.propose(next.clone(), access.clone()).await;
    port.valid.store(true, Ordering::Release);
    assert_eq!(home.propose(next, access.clone()).await.unwrap(), key);
    let queue = read(&home, json!({"op":"inbox"})).await.unwrap();
    assert_eq!(queue["receipts"][0]["state"], "queued");
    assert_eq!(stale, Err(Error::Forbidden));
    assert!(queue["receipts"][0]["reason"].is_null());
    assert_eq!(
        read(&home, json!({"op":"learning"})).await.unwrap()["receipts"],
        json!([])
    );
    curate(&home).await.unwrap();
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(history["receipts"][0]["state"], "published");
    assert_eq!(history["receipts"][0]["commit"], remote.tip());
    assert_eq!(history["receipts"][0]["verifiedCount"], 1);
    assert!(
        remote
            .server(&["show", "HEAD:lessons/races.md"])
            .contains("Check the revision")
    );
    for error in [Error::SecretDetected, Error::Forbidden, Error::TooLarge] {
        let mut rejected = original.clone();
        rejected.proposal.title = error.code().into();
        *port.refused.relock() = Some((error.code().into(), error.clone()));
        home.propose(rejected.clone(), access.clone())
            .await
            .unwrap();
        assert_eq!(curate(&home).await, Err(error));
        rejected.proof = "fresh verification".into();
        home.propose(rejected, access.clone()).await.unwrap();
    }
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn distinct_valid_rechecks_strengthen_one_local_receipt_across_restarts() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    let access: Authority = Arc::new(|| true);
    let recheck = |run: &str, source: &str| {
        let mut next = proposal();
        next.source = source.into();
        next.proof = json!({"execution":run,"other":source}).to_string();
        next
    };
    let first = recheck("verification-one", "first");
    let key = home.propose(first.clone(), access.clone()).await.unwrap();
    curate(&home).await.unwrap();
    let published = remote.tip();
    let second = recheck("verification-two", "second");
    port.valid.store(false, Ordering::Release);
    let stale = home.propose(second.clone(), access.clone()).await;
    port.valid.store(true, Ordering::Release);
    for item in [
        first,
        second,
        recheck("verification-two", "another envelope"),
    ] {
        assert_eq!(home.propose(item, access.clone()).await.unwrap(), key);
    }
    drop(home);
    let home = remote.restarted("a").await;
    home.register_curator(port.clone()).unwrap();
    sync(&home).await.unwrap();
    for run in ["verification-two", "verification-one", "verification-three"] {
        assert_eq!(
            home.propose(recheck(run, "reloaded"), access.clone())
                .await
                .unwrap(),
            key
        );
    }
    curate(&home).await.unwrap();
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    let receipts = history["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["state"], "published");
    assert_eq!(receipts[0]["verifiedCount"], 3);
    assert_eq!(stale, Err(Error::Forbidden));
    assert_eq!(receipts[0]["commit"], published);
    assert!(!history.to_string().contains("verification-"));
    assert_eq!(port.prepared.load(Ordering::Acquire), 1);
    assert_eq!(remote.tip(), published);
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn a_queued_submission_uses_the_latest_valid_proof_and_counts_only_independent_passes() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    home.register_curator(Quorum::new()).unwrap();
    for proof in ["expired", "first pass", "second pass", "first pass"] {
        let mut item = proposal();
        item.proof = proof.into();
        home.propose(item, Arc::new(|| true)).await.unwrap();
    }
    let (queue, _) = home
        .binding()
        .unwrap()
        .local
        .relock()
        .inbox
        .queued()
        .unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].proof, "second pass");
    curate(&home).await.unwrap();
    let history = read(&home, json!({"op":"learning"})).await.unwrap();
    assert_eq!(history["receipts"][0]["state"], "published");
    assert_eq!(history["receipts"][0]["verifiedCount"], 2);
    assert_eq!(remote.count(), "2");
}

#[tokio::test]
async fn prepare_refusals_are_terminal_for_only_the_offending_proposal() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    for error in [Error::Forbidden, Error::SecretDetected] {
        let title = error.code();
        *port.refused.relock() = Some((title.into(), error.clone()));
        let key = submit_titled(&home, title).await;
        assert_eq!(curate(&home).await, Err(error));
        assert_eq!(submit_titled(&home, title).await, key);
        let result = read(&home, json!({"op":"learning"})).await.unwrap();
        assert!(
            result["receipts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|receipt| {
                    receipt["proposal"]["title"] == title
                        && receipt["state"] == "rejected"
                        && receipt["reason"] == title
                        && receipt["commit"].is_null()
                })
        );
        let status = read(&home, json!({"op":"status"})).await.unwrap();
        assert_eq!(status["snapshot"]["sync"], "clean");
        assert!(home.verified());
        assert_eq!(status["snapshot"]["pendingProposals"], 1);
        assert!(port.active.relock().is_none());
        assert_eq!(remote.count(), "1");
    }
    drop(home);
    let home = remote.restarted("a").await;
    home.register_curator(port.clone()).unwrap();
    *port.refused.relock() = Some((proposal().proposal.title, Error::CuratorBusy));
    assert_eq!(curate(&home).await, Err(Error::CuratorBusy));
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"][0]["state"],
        "queued"
    );
    *port.refused.relock() = None;
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "2");
    assert_eq!(
        read(&home, json!({"op":"inbox"})).await.unwrap()["receipts"],
        json!([])
    );
}

fn advance_on_reservation(port: &Quorum, writer: Arc<Remote>) {
    *port.advance.relock() = Some(Box::new(move || {
        git(
            writer.dir.path(),
            &["clone", "--template=", "server.git", "editor"],
        );
        let checkout = writer.dir.path().join("editor");
        std::fs::write(checkout.join("elsewhere.md"), "External note").unwrap();
        git(&checkout, &["add", "--", "elsewhere.md"]);
        git(&checkout, &["commit", "-m", "Concurrent external edit"]);
        git(&checkout, &["push", "origin", "HEAD:refs/heads/main"]);
    }));
}

#[tokio::test]
async fn remote_advance_after_reservation_requires_fresh_election_and_fresh_content() {
    let remote = Remote::new();
    let home = remote.connected("a").await;
    let port = Quorum::new();
    home.register_curator(port.clone()).unwrap();
    submit(&home).await;
    advance_on_reservation(&port, remote.clone());
    curate(&home).await.unwrap();
    assert_eq!(remote.count(), "3");
    assert_eq!(
        remote.server(&["show", "HEAD:elsewhere.md"]),
        "External note"
    );
    assert_eq!(port.prepared.load(Ordering::Acquire), 2);
    let candidates = port.candidates.relock();
    assert_eq!(candidates.len(), 2);
    assert_ne!(candidates[0].oid, candidates[1].oid);
    assert_eq!(remote.tip(), candidates[1].oid);
}

#[test]
fn a_lease_requires_this_device_a_current_head_and_distinct_majority_votes() {
    let election = Election {
        binding: "repo".into(),
        device: "b".into(),
        head: "checked".into(),
        keys: vec!["proposal".into()],
    };
    let port = Quorum::new();
    let mut lease = port.acquire(&election).unwrap();
    lease.votes = vec!["b".into(), "c".into()];
    assert!(lease.covers(&election));
    for votes in [vec!["a", "c"], vec!["b", "b"], vec!["b", "d"], vec!["b"]] {
        let mut invalid = lease.clone();
        invalid.votes = votes.into_iter().map(str::to_owned).collect();
        assert!(!invalid.covers(&election));
    }
    for invalid in [
        Lease {
            generation: 0,
            ..lease.clone()
        },
        Lease {
            expires_at: 0,
            ..lease.clone()
        },
        Lease {
            head: "old".into(),
            ..lease.clone()
        },
        Lease {
            binding: "other".into(),
            ..lease.clone()
        },
        Lease {
            device: "c".into(),
            ..lease.clone()
        },
        Lease {
            token: String::new(),
            ..lease.clone()
        },
        Lease {
            members: vec!["b".into(), "b".into(), "c".into()],
            ..lease.clone()
        },
    ] {
        assert!(!invalid.covers(&election));
    }
    port.release(&lease);
}
