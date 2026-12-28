use super::*;
use crate::agentctl::service::home_repo::tests::Fixture;

#[tokio::test]
async fn a_repository_only_refactor_uses_the_ballot_without_a_proposal_or_model() {
    let fixture = Fixture::new().await;
    let (_control, _) = fixture.owner();
    for (path, body) in [
        (
            "earlier.md",
            "---\nsuperseded_by: newer.md\n---\n# Prior decision\n",
        ),
        ("newer.md", "---\ncustom: keep\n---\n# Current decision\n"),
        ("guide.md", "# Database recovery guide\n"),
        (
            "how-to.md",
            "Read Database recovery guide before continuing.\n",
        ),
    ] {
        fixture.save(path, body).await;
    }
    let run = async || fixture.manage(json!({"op":"runRefactor"})).await.unwrap();
    let reply = run().await;
    assert_eq!(reply["refactored"], 2);
    assert_eq!(reply["snapshot"]["pendingProposals"], 0);
    assert!(
        fixture
            .server(&["show", "HEAD:earlier.md"])
            .contains("status: superseded")
    );
    let newer = fixture.server(&["show", "HEAD:newer.md"]);
    assert!(newer.contains("supersedes: earlier.md"));
    assert!(newer.contains("custom: keep"));
    assert!(
        fixture
            .server(&["show", "HEAD:how-to.md"])
            .contains("[[guide.md]]")
    );
    let learning = fixture.read(json!({"op":"learning"})).await.unwrap();
    assert_eq!(learning["refactors"][0]["curator"], json!({"mode":"rules"}));
    assert_eq!(learning["receipts"], json!([]));
    assert_eq!(run().await["refactored"], 0);
    assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "3");
}

#[test]
fn background_refactors_wait_for_local_work_across_all_windows() {
    let working = |state: Value| {
        let mut row = json!({"tabId":"t","status":"ready"});
        row.as_object_mut()
            .unwrap()
            .extend(state.as_object().unwrap().clone());
        working_here(&serde_json::from_value(row).unwrap())
    };
    for row in [
        json!({"busy":true}),
        json!({"status":"starting"}),
        json!({"status":"running","hidden":true}),
        json!({"status":"restarting"}),
        json!({"settling":true}),
        json!({"setupPending":true}),
        json!({"resuming":true}),
    ] {
        assert!(working(row.clone()), "{row}");
    }
    assert!(!working(json!({})));
    assert!(!working(json!({"busy":true, "device":"other"})));
    assert!(!working(json!({"status":"running", "viewing":true})));
    assert_eq!(Curator::new(Weak::new(), Weak::new(), None).idle_ms(), 0);
}

fn round() -> Round {
    Round {
        head: "a".repeat(40),
        keys: vec!["b".repeat(64)],
        members: Members::from(["a".into(), "b".into(), "c".into()]),
    }
}

fn term(generation: u64) -> Term {
    Term {
        generation,
        token: format!("{generation:064x}"),
        expires: generation * 1000,
    }
}

#[test]
fn ballots_survive_restart_fence_owners_and_retain_ambiguous_commits() {
    let mut state = Ballot::default();
    let round = round();
    let members = &round.members;
    let elect = |n| Request::Vote {
        round: round.clone(),
        term: term(n),
    };
    let check = |n| Request::Fence {
        round: round.clone(),
        term: term(n),
        voters: members.clone(),
        publish: true,
    };
    assert!(state.answer("a", members, &elect(1), 1).unwrap().1);
    assert!(state.answer("a", members, &check(1), 2).is_err());
    assert!(state.active_actor(2).is_none());
    assert!(
        state
            .answer(
                "a",
                members,
                &Request::Reserve {
                    round: round.clone(),
                    term: term(1),
                    voters: members.clone(),
                    oid: "e".repeat(40)
                },
                3
            )
            .is_ok()
    );
    assert!(state.answer("a", members, &check(1), 4).is_ok());
    let mut restored: Ballot =
        serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    assert_eq!(restored.active_actor(5), Some(("a", members)));
    assert!(restored.active_actor(1000).is_none());
    assert!(restored.answer("b", members, &elect(2), 5).is_err());
    assert!(restored.answer("b", members, &check(1), 6).is_err());
    assert!(restored.answer("a", members, &check(1), 1000).is_err());
    let vote = restored.answer("b", members, &elect(2), 1001).unwrap().0;
    assert!(vote.receipts[&round.keys[0]].contains(&"e".repeat(40)));
    assert!(
        !restored
            .answer("a", members, &Request::Release { term: term(1) }, 1002)
            .unwrap()
            .1
    );
    assert!(restored.answer("c", members, &elect(3), 1003).is_err());
    assert!(
        restored
            .answer("b", members, &Request::Release { term: term(2) }, 1004)
            .unwrap()
            .1
    );
    assert!(restored.answer("b", members, &elect(2), 1005).is_err());
}

#[test]
fn a_new_membership_needs_an_overlapping_majority() {
    let mut state = Ballot::default();
    let old = round();
    let members = &old.members;
    state
        .answer(
            "a",
            members,
            &Request::Vote {
                round: old.clone(),
                term: term(1),
            },
            1,
        )
        .unwrap();
    state
        .answer(
            "a",
            members,
            &Request::Fence {
                round: old.clone(),
                term: term(1),
                voters: members.clone(),
                publish: false,
            },
            2,
        )
        .unwrap();
    let smaller = Round {
        members: Members::from(["a".into()]),
        ..old.clone()
    };
    let vote = Request::Vote {
        round: smaller.clone(),
        term: term(2),
    };
    assert!(state.answer("a", members, &vote, 1001).is_err());
    let (answer, _) = state.answer("a", &smaller.members, &vote, 1001).unwrap();
    assert_eq!(answer.previous, *members);
    assert!(!majority(&answer.previous, &smaller.members));
    let fence = Request::Fence {
        round: smaller.clone(),
        term: term(2),
        voters: smaller.members.clone(),
        publish: false,
    };
    assert!(state.answer("a", &smaller.members, &fence, 1002).is_err());
}

struct Cluster {
    actor: String,
    nodes: Arc<Mutex<BTreeMap<String, Weak<Curator>>>>,
    offline: Arc<Mutex<Members>>,
}

impl Peers for Cluster {
    fn members(&self, _: &HomeRepo, _: &str) -> Members {
        self.nodes.relock().keys().cloned().collect()
    }
    fn name(&self, peer: &str) -> Option<String> {
        Some(format!("Computer {peer}"))
    }
    fn ask(&self, binding: &str, peers: &Members, question: &Request) -> Answers {
        let nodes = self.nodes.relock().clone();
        let offline = self.offline.relock().clone();
        peers
            .iter()
            .filter_map(|id| {
                if offline.contains(id) || offline.contains(&self.actor) {
                    return None;
                }
                let voter = nodes.get(id)?.upgrade()?;
                let access: Authority = Arc::new(|| true);
                let reply = voter
                    .handle(&self.actor, binding, json!(question), &access)
                    .and_then(|v| serde_json::from_value(v).map_err(|_| Error::CuratorBusy));
                Some((id.clone(), reply))
            })
            .collect()
    }
}

struct ThreeHomes {
    homes: Vec<Arc<HomeRepo>>,
    group: Vec<(Arc<Curator>, Election)>,
    offline: Arc<Mutex<Members>>,
}

async fn three_homes(fixture: &Fixture, control: Weak<Inner>) -> ThreeHomes {
    let binding = fixture.home.active_binding().unwrap();
    let head = fixture.read(json!({"op":"history"})).await.unwrap()["commits"][0]["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut homes = vec![fixture.home.clone()];
    for device in ["b", "c"] {
        let home = HomeRepo::test_with_remote(
            &fixture.dir.path().join(device),
            device,
            &fixture.dir.path().join("server.git"),
            fixture.public.clone(),
        );
        home.request(
            momo_services::home_repo::Channel::Manage,
            json!({"op":"connect","repository":"sample/home"}),
            Arc::new(|| true),
            None,
        )
        .await
        .unwrap();
        homes.push(home);
    }
    let nodes = Arc::new(Mutex::new(BTreeMap::new()));
    let offline: Arc<Mutex<Members>> = Arc::default();
    let group = homes
        .iter()
        .map(|home| {
            let actor = home.owner_device().to_owned();
            let curator = Arc::new(Curator {
                control: control.clone(),
                home: Arc::downgrade(home),
                survey: Mutex::default(),
                peers: Box::new(Cluster {
                    actor: actor.clone(),
                    nodes: nodes.clone(),
                    offline: offline.clone(),
                }),
            });
            nodes
                .relock()
                .insert(actor.clone(), Arc::downgrade(&curator));
            let election = Election {
                binding: binding.clone(),
                device: actor,
                head: head.clone(),
                keys: vec!["b".repeat(64)],
            };
            (curator, election)
        })
        .collect();
    ThreeHomes {
        homes,
        group,
        offline,
    }
}

#[tokio::test]
async fn quorum_diagnostics_explain_a_blocked_publication_and_follow_the_actual_push() {
    use super::super::Connection;
    use momo_services::home_repo::{
        Channel,
        curator::{Kind, Proposal},
    };

    let fixture = Fixture::new().await;
    let (control, caller) = fixture.unbound_owner();
    let cluster = three_homes(&fixture, Arc::downgrade(&control.0)).await;
    let curator = cluster.group[0].0.clone();
    fixture.home.register_curator(curator.clone()).unwrap();
    assert!(
        control
            .home
            .connection
            .set(Connection {
                home: fixture.home.clone(),
                curator,
            })
            .is_ok()
    );
    let ctx = control.home_access(&caller).await.unwrap();
    let proposal = Proposal {
        kind: Kind::Lesson,
        title: "Rebuild the parser cache".into(),
        problem: "The parser cache outlived a schema migration.".into(),
        resolution: "Invalidate the parser cache when migrating the schema.".into(),
        applies_to: vec!["file:src/parser.rs".into()],
        evidence: vec!["The parser regression suite passed.".into()],
        suggested_links: vec![],
    };
    ctx.verified_recovery("parser cache", proposal.clone(), "test-run")
        .await
        .unwrap();
    let run = async || fixture.manage(json!({"op":"runCurator"})).await;
    let pipeline = async || {
        fixture.read(json!({"op":"status"})).await.unwrap()["snapshot"]["automation"]["pipeline"]
            .take()
    };
    let sync_b = async || {
        cluster.homes[1]
            .request(
                Channel::Manage,
                json!({"op":"sync"}),
                Arc::new(|| true),
                None,
            )
            .await
            .unwrap();
    };
    cluster.offline.relock().extend(["b".into(), "c".into()]);
    assert_eq!(run().await, Err(Error::CuratorBusy));
    let offline = pipeline().await;
    assert_eq!(
        offline["quorumStatus"],
        json!({"requiredVotes":2,"receivedVotes":1,"reason":"offline"})
    );
    assert_eq!(offline["droppedByReason"]["waiting_for_quorum"], 1);
    assert_eq!(offline["published"], 0);
    assert!(offline["nextCuratorAt"].is_number());

    fixture.save("unrelated.md", "# Another edit\n").await;
    fixture.manage(json!({"op":"sync"})).await.unwrap();
    cluster.offline.relock().remove("b");
    assert_eq!(run().await, Err(Error::CuratorBusy));
    let stale = pipeline().await;
    assert_eq!(
        stale["quorumStatus"],
        json!({"requiredVotes":2,"receivedVotes":1,"reason":"head_mismatch"})
    );
    assert_eq!(stale["droppedByReason"]["waiting_for_quorum"], 2);
    assert_eq!(stale["published"], 0);
    assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "2");

    sync_b().await;
    run().await.unwrap();
    let published = pipeline().await;
    assert_eq!(
        published["quorumStatus"],
        json!({"requiredVotes":2,"receivedVotes":2,"reason":null})
    );
    assert_eq!(
        published["droppedByReason"],
        json!({"waiting_for_quorum":2})
    );
    assert_eq!(published["queued"], 1);
    assert_eq!(published["published"], 1);
    assert!(published["nextCuratorAt"].is_null());
    assert_eq!(
        fixture.read(json!({"op":"health"})).await.unwrap()["pipeline"],
        published
    );
    assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "3");
    assert!(
        fixture
            .server(&["show", "HEAD"])
            .contains(&proposal.resolution)
    );

    sync_b().await;
    let forged = Submission {
        proposal: Proposal {
            title: "Another issue".into(),
            ..proposal
        },
        source: "fixture".into(),
        proof: "forged".into(),
    };
    fixture
        .home
        .propose(forged, Arc::new(|| true))
        .await
        .unwrap();
    assert_eq!(run().await, Err(Error::Forbidden));
    let rejected = pipeline().await;
    assert_eq!(rejected["rejected"], 1);
    assert_eq!(rejected["droppedByReason"]["evidence_expired"], 1);
    assert_eq!(fixture.server(&["rev-list", "--count", "HEAD"]), "3");
}

#[tokio::test]
async fn simultaneous_claims_share_one_quorum_and_partitions_cannot_publish() {
    let fixture = Fixture::new().await;
    let ThreeHomes {
        homes: _homes,
        group,
        offline,
    } = three_homes(&fixture, Weak::new()).await;
    let binding = fixture.home.active_binding().unwrap();
    for (curator, e) in &group {
        assert!(curator.candidates(e).unwrap().is_empty());
    }
    let barrier = std::sync::Barrier::new(group.len());
    let mut winners = std::thread::scope(|threads| {
        let joins = group
            .iter()
            .enumerate()
            .map(|(i, (curator, e))| {
                let barrier = &barrier;
                threads.spawn(move || {
                    barrier.wait();
                    curator.acquire(e).ok().map(|lease| (i, lease))
                })
            })
            .collect::<Vec<_>>();
        joins
            .into_iter()
            .filter_map(|join| join.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(winners.len() <= 1);
    let (i, lease) = winners.pop().unwrap_or_else(|| {
        let (curator, e) = &group[0];
        curator.candidates(e).unwrap();
        (0, curator.acquire(e).unwrap())
    });
    let (leader, e) = &group[i];
    assert!(leader.active_device(&binding).is_none());
    assert!(leader.current(&lease, e, Phase::Claim));
    assert_eq!(json!(leader.active_device(&binding)), "local");
    assert!(leader.active_device("unrelated").is_none());
    for (peer, candidate) in &group {
        if candidate.device != e.device && lease.votes.contains(&candidate.device) {
            assert_eq!(
                json!(peer.active_device(&binding)),
                json!({"name":format!("Computer {}",e.device)})
            );
        }
    }
    for (rival, other) in group.iter().filter(|(_, other)| other.device != e.device) {
        rival.candidates(other).unwrap();
        assert!(rival.acquire(other).is_err());
    }
    let oid = "c".repeat(40);
    leader.reserve(&lease, e, &oid).unwrap();
    assert!(leader.current(&lease, e, Phase::Publish));
    offline.relock().insert(e.device.clone());
    assert!(!leader.current(&lease, e, Phase::Publish));
    assert!(leader.candidates(e).is_err());
    let (rival, other) = &group[(i + 1) % group.len()];
    assert_eq!(rival.candidates(other).unwrap()[0].oid, oid);
    assert!(rival.acquire(other).is_err());
    offline.relock().clear();
    leader.release(&lease);
    assert!(
        group
            .iter()
            .all(|(c, _)| c.active_device(&binding).is_none())
    );
    rival.candidates(other).unwrap();
    let newer = rival.acquire(other).unwrap();
    assert!(newer.generation > lease.generation);
    assert!(!leader.current(&lease, e, Phase::Commit));
    rival.release(&newer);
}
