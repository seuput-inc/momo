//! One short-lived curator per private binding. Only term data, proposal
//! hashes and candidate commit IDs cross the authenticated device channel.
mod ballot;
mod refactor;
#[cfg(test)]
mod tests;

use super::super::{ControlTab, Inner, sessions, types::TabStatus};
use super::{AgentControl, HomeRepo, documents, evidence};
use crate::sidecar::single_shot;
use ballot::{Ballot, Members, Receipts, Reply, Request, Round, Term, digest, majority};
use momo_base::{clock::wall_ms, relock::Relock, sha256_hex};
use momo_remote::remote::devices::{Devices, host_call, naming::device_name};
use momo_services::home_repo::{
    Authority, Error, QuorumReason, QuorumStatus, Result,
    curator::{
        ActiveDevice, Assistance, Candidate, CuratorPort, DocumentEdit, Election, Lease, Phase,
        Record, RefactorAdvice, RefactorPair, Submission, check_prose,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

type Answers = BTreeMap<String, Result<Reply>>;

trait Peers: Send + Sync {
    fn members(&self, home: &HomeRepo, binding: &str) -> Members;
    fn name(&self, peer: &str) -> Option<String>;
    fn ask(&self, binding: &str, peers: &Members, question: &Request) -> Answers;
}

struct Paired(Option<Arc<Devices>>);

impl Peers for Paired {
    fn name(&self, peer: &str) -> Option<String> {
        self.0.as_ref()?.paired_name(peer)
    }

    fn members(&self, home: &HomeRepo, binding: &str) -> Members {
        let mut members = Members::from([home.owner_device().to_owned()]);
        if let Some(links) = &self.0 {
            for row in links.paired_peers().as_array().into_iter().flatten() {
                if let Some(peer) = row["deviceId"].as_str()
                    && let Some(key) = links.home_repo_peer_key(peer)
                {
                    let grant = home.peer_grant(binding, &key);
                    // Count authorized offline members, too. Only their
                    // votes, never our membership, depend on a live link.
                    if grant.read && grant.manage {
                        members.insert(peer.to_owned());
                    }
                }
            }
        }
        members
    }

    fn ask(&self, binding: &str, peers: &Members, question: &Request) -> Answers {
        let Some(links) = &self.0 else {
            return BTreeMap::new();
        };
        let calls = peers.iter().map(|peer| async move {
            let link = links.home_repo_link(peer)?;
            let params = json!({"ownerDevice":peer,"binding":binding,
                "request":{"op":"curator","message":question}});
            let answer =
                host_call::request_in(links, peer, "host.homeRepo.manage", params, Some(3000))
                    .await;
            if links.home_repo_link(peer) != Some(link) {
                return None;
            }
            let reply = match answer {
                Ok(value) => serde_json::from_value(value).map_err(|_| Error::CuratorBusy),
                Err(e) if e.code == "revision_conflict" => Err(Error::RevisionConflict),
                Err(e) if e.code == "remote_offline" => return None,
                Err(_) => Err(Error::CuratorBusy),
            };
            Some((peer.clone(), reply))
        });
        tokio::runtime::Handle::current()
            .block_on(futures_util::future::join_all(calls))
            .into_iter()
            .flatten()
            .collect()
    }
}

struct Survey {
    binding: String,
    round: Round,
    generation: u64,
    receipts: Receipts,
}

pub(super) struct Curator {
    control: Weak<Inner>,
    home: Weak<HomeRepo>,
    peers: Box<dyn Peers>,
    survey: Mutex<Option<Survey>>,
}

impl Curator {
    pub fn new(control: Weak<Inner>, home: Weak<HomeRepo>, devices: Option<Arc<Devices>>) -> Self {
        Self {
            control,
            home,
            peers: Box::new(Paired(devices)),
            survey: Mutex::default(),
        }
    }

    fn binding(&self, id: &str) -> Result<(Arc<HomeRepo>, Authority)> {
        let home = self.home.upgrade().ok_or(Error::NotConnected)?;
        let (active, _, access) = home.agent_binding()?;
        if active != id {
            return Err(Error::Forbidden);
        }
        Ok((home, access))
    }

    fn adviser(&self) -> Result<(AgentControl, PathBuf)> {
        let control = AgentControl(self.control.upgrade().ok_or(Error::CuratorBusy)?);
        let profile = control.bots().profile().ok_or(Error::Offline)?.to_owned();
        Ok((control, profile))
    }

    /// A page cannot select the actor or send a vote for this computer.
    pub fn handle(
        &self,
        peer: &str,
        id: &str,
        message: Value,
        access: &Authority,
    ) -> Result<Value> {
        let (home, verified) = self.binding(id)?;
        if !access()
            || peer == home.owner_device()
            || serde_json::to_vec(&message).map_or(true, |v| v.len() > 16 * 1024)
        {
            return Err(Error::Forbidden);
        }
        let request = serde_json::from_value(message).map_err(|_| Error::Forbidden)?;
        let permission = access.clone();
        let live: Authority = Arc::new(move || verified() && permission());
        let reply = self.answer(&home, peer, id, &request, &live)?;
        if !live() {
            return Err(Error::Forbidden);
        }
        serde_json::to_value(reply).map_err(|_| Error::CuratorBusy)
    }

    fn answer(
        &self,
        home: &HomeRepo,
        actor: &str,
        id: &str,
        request: &Request,
        access: &Authority,
    ) -> Result<Reply> {
        let roster = self.peers.members(home, id);
        if !roster.contains(actor) {
            return Err(Error::Forbidden);
        }
        let head = request.round().map(|r| r.head.as_str());
        home.curator_record(id, head, Record::Ballot, access, |record: &mut Ballot| {
            record.answer(actor, &roster, request, wall_ms())
        })
    }

    fn round(&self, e: &Election) -> Result<Round> {
        let (home, _) = self.binding(&e.binding)?;
        if home.owner_device() != e.device {
            return Err(Error::Forbidden);
        }
        Ok(Round {
            head: e.head.clone(),
            keys: e.keys.clone(),
            members: self.peers.members(&home, &e.binding),
        })
    }

    /// No local state lock spans a network exchange. Re-read both the
    /// authority and the roster after waiting for every pinned peer.
    fn exchange(
        &self,
        id: &str,
        request: &Request,
        voters: &Members,
    ) -> Result<BTreeMap<String, Reply>> {
        let (home, access) = self.binding(id)?;
        let actor = home.owner_device();
        let local = self
            .answer(&home, actor, id, request, &access)
            .map_err(|error| {
                if let Some(round) = request.round()
                    && access()
                    && matches!(error, Error::RevisionConflict | Error::CuratorBusy)
                {
                    let reason = if error == Error::RevisionConflict {
                        QuorumReason::HeadMismatch
                    } else {
                        QuorumReason::VoteRefused
                    };
                    home.record_quorum(
                        id,
                        QuorumStatus {
                            required_votes: round.members.len() / 2 + 1,
                            received_votes: 0,
                            reason: Some(reason),
                        },
                    );
                    return Error::CuratorBusy;
                }
                error
            })?;
        let mut others = voters.clone();
        others.remove(actor);
        let mut replies = BTreeMap::new();
        let mut missing = QuorumReason::Offline;
        for (peer, answer) in self.peers.ask(id, &others, request) {
            if !others.contains(&peer) {
                continue;
            }
            match answer {
                Ok(reply) => {
                    replies.insert(peer, reply);
                }
                Err(Error::RevisionConflict) => missing = QuorumReason::HeadMismatch,
                Err(_) if matches!(missing, QuorumReason::Offline) => {
                    missing = QuorumReason::VoteRefused
                }
                Err(_) => {}
            }
        }
        replies.insert(actor.to_owned(), local);
        if !access() {
            return Err(Error::CuratorBusy);
        }
        if let Some(round) = request.round() {
            let received = replies.keys().cloned().collect();
            let (required, reason) = if round.members != self.peers.members(&home, id) {
                (&round.members, Some(QuorumReason::MembershipChanged))
            } else if !majority(&round.members, &received) {
                (&round.members, Some(missing))
            } else if let Some(previous) = replies
                .values()
                .map(|r| &r.previous)
                .find(|m| !majority(m, &received))
            {
                (previous, Some(QuorumReason::MembershipChanged))
            } else {
                (&round.members, None)
            };
            // A successful inspection is not a vote. A failed inspection
            // reports the count of eligible replies that prevented a vote.
            if reason.is_some() || !matches!(request, Request::Inspect { .. }) {
                home.record_quorum(
                    id,
                    QuorumStatus {
                        required_votes: required.len() / 2 + 1,
                        received_votes: required.intersection(&received).count(),
                        reason,
                    },
                );
            }
            if reason.is_some() {
                return Err(Error::CuratorBusy);
            }
        }
        Ok(replies)
    }

    fn fence(&self, lease: &Lease, e: &Election, publish: bool, oid: Option<&str>) -> Result<()> {
        let round = self.round(e)?;
        let voters: Members = lease.votes.iter().cloned().collect();
        if lease.device != e.device
            || lease.binding != e.binding
            || lease.head != e.head
            || lease.expires_at <= wall_ms()
            || lease.members.iter().ne(round.members.iter())
            || !voters.contains(&lease.device)
            || !voters.is_subset(&round.members)
            || !majority(&round.members, &voters)
        {
            return Err(Error::CuratorBusy);
        }
        let term = Term::from(lease);
        let request = match oid {
            Some(id) => Request::Reserve {
                round,
                term,
                voters: voters.clone(),
                oid: id.to_owned(),
            },
            None => Request::Fence {
                round,
                term,
                voters: voters.clone(),
                publish,
            },
        };
        self.exchange(&e.binding, &request, &voters)?;
        if lease.expires_at <= wall_ms() {
            return Err(Error::CuratorBusy);
        }
        Ok(())
    }
}

// The host worker budget excludes a person's own turns. Include those here,
// including background work still settling after the last turn.
fn working_here(tab: &ControlTab) -> bool {
    !tab.viewing
        && tab.device.is_none()
        && (tab.busy
            || tab.setup_pending
            || tab.resuming
            || tab.settling
            || matches!(
                tab.status,
                TabStatus::Starting | TabStatus::Running | TabStatus::Restarting
            ))
}

impl CuratorPort for Curator {
    fn idle_ms(&self) -> u64 {
        let Some(control) = self.control.upgrade() else {
            return 0;
        };
        if control.host.port().is_closed()
            || sessions::queue::inflight() != 0
            || control.host.state().tabs.iter().any(working_here)
        {
            return 0;
        }
        momo_base::sys::system_idle_ms()
    }

    fn active_device(&self, id: &str) -> Option<ActiveDevice> {
        let (home, access) = self.binding(id).ok()?;
        let (actor, members) = home
            .curator_record(id, None, Record::Ballot, &access, |record: &mut Ballot| {
                let active = record
                    .active_actor(wall_ms())
                    .map(|(actor, members)| (actor.to_owned(), members.clone()));
                Ok((active, false))
            })
            .ok()??;
        if self.peers.members(&home, id) != members || !access() {
            return None;
        }
        if actor == home.owner_device() {
            return Some(ActiveDevice::Local);
        }
        let name = device_name(&Value::String(self.peers.name(&actor)?))?;
        if name == actor || name.chars().any(char::is_control) || check_prose(&name).is_err() {
            return None;
        }
        Some(ActiveDevice::Peer { name })
    }

    fn candidates(&self, e: &Election) -> Result<Vec<Candidate>> {
        let round = self.round(e)?;
        let replies = self.exchange(
            &e.binding,
            &Request::Inspect {
                round: round.clone(),
            },
            &round.members,
        )?;
        let mut survey = Survey {
            binding: e.binding.clone(),
            round,
            generation: 0,
            receipts: Receipts::new(),
        };
        let mut candidates = BTreeMap::<String, Vec<String>>::new();
        for reply in replies.into_values() {
            survey.generation = survey.generation.max(reply.generation);
            for (key, oids) in reply.receipts {
                if !e.keys.contains(&key) || !oids.iter().all(|oid| digest(oid, 40)) {
                    return Err(Error::CuratorBusy);
                }
                for oid in oids {
                    if survey
                        .receipts
                        .entry(key.clone())
                        .or_default()
                        .insert(oid.clone())
                    {
                        candidates.entry(oid).or_default().push(key.clone());
                    }
                }
            }
        }
        *self.survey.relock() = Some(survey);
        Ok(candidates
            .into_iter()
            .map(|(oid, keys)| Candidate {
                binding: e.binding.clone(),
                keys,
                oid,
            })
            .collect())
    }

    fn acquire(&self, e: &Election) -> Result<Lease> {
        let round = self.round(e)?;
        let survey = self
            .survey
            .relock()
            .take()
            .filter(|s| {
                s.binding == e.binding
                    && s.round.head == round.head
                    && s.round.members == round.members
                    && e.keys.iter().all(|key| s.round.keys.contains(key))
            })
            .ok_or(Error::CuratorBusy)?;
        let mut bytes = [0u8; 32];
        momo_base::sys::random(&mut bytes).map_err(|_| Error::CuratorBusy)?;
        let now = wall_ms();
        let mut lease = Lease {
            device: e.device.clone(),
            binding: e.binding.clone(),
            head: e.head.clone(),
            generation: now.max(survey.generation.saturating_add(1)),
            token: sha256_hex(&bytes),
            // Leave room for small clock offsets without extending a remote vote.
            expires_at: now.saturating_add(ballot::TERM_MS - 30_000),
            members: round.members.iter().cloned().collect(),
            votes: Vec::new(),
        };
        let result = self.exchange(
            &e.binding,
            &Request::Vote {
                round: round.clone(),
                term: Term::from(&lease),
            },
            &round.members,
        );
        if let Ok(replies) = result
            && lease.expires_at > wall_ms()
            && replies.values().all(|r| {
                r.generation == lease.generation
                    && r.receipts.iter().all(|(k, oids)| {
                        survey
                            .receipts
                            .get(k)
                            .is_some_and(|seen| oids.is_subset(seen))
                    })
            })
        {
            lease.votes = replies.into_keys().collect();
            return Ok(lease);
        }
        // This also withdraws votes whose acknowledgement was lost. A late
        // release for an older token cannot unseat a newer leader.
        self.release(&lease);
        Err(Error::CuratorBusy)
    }

    fn reserve(&self, lease: &Lease, e: &Election, oid: &str) -> Result<()> {
        self.fence(lease, e, false, Some(oid))
    }

    fn current(&self, lease: &Lease, e: &Election, phase: Phase) -> bool {
        self.fence(lease, e, phase == Phase::Publish, None).is_ok()
    }

    fn evidence_valid(&self, proposal: &Submission) -> bool {
        self.control
            .upgrade()
            .is_some_and(|inner| evidence::valid(&AgentControl(inner), proposal))
    }

    fn private_submission(&self, proposal: &Submission) -> Result<bool> {
        let inner = self.control.upgrade().ok_or(Error::CuratorBusy)?;
        evidence::private_submission(&AgentControl(inner), proposal)
    }

    fn verified_target(
        &self,
        binding: &str,
        proposal: &momo_services::home_repo::curator::Proposal,
    ) -> Option<(String, String)> {
        let (home, access) = self.binding(binding).ok()?;
        documents::verified_target(&home, access, proposal)
    }

    fn model(&self) -> Option<String> {
        let (_control, profile) = self.adviser().ok()?;
        single_shot::curator_model(&profile)
    }

    fn assist(&self, lease: &Lease, proposals: &[Submission]) -> Result<Assistance> {
        let (home, access) = self.binding(&lease.binding)?;
        let (_control, profile) = self.adviser()?;
        documents::advise(&home, access, proposals, |prompt| {
            // Catalog reads may take time. Recheck provenance before sending
            // any text, without keeping a service or account lock across I/O.
            if lease.expires_at <= wall_ms()
                || !proposals.iter().all(|p| self.eligible(p) == Ok(true))
            {
                return None;
            }
            tokio::runtime::Handle::current().block_on(single_shot::curate(&profile, prompt))
        })
    }

    fn advise_refactor(&self, lease: &Lease, pairs: &[RefactorPair]) -> Result<RefactorAdvice> {
        let (home, access) = self.binding(&lease.binding)?;
        let (control, profile) = self.adviser()?;
        refactor::advise(pairs, |prompt| {
            if lease.device != home.owner_device()
                || single_shot::curator_model(&profile).is_none()
                || control.host.port().is_closed()
                || lease.expires_at <= wall_ms()
                || !access()
            {
                return None;
            }
            tokio::runtime::Handle::current().block_on(single_shot::curate(&profile, prompt))
        })
    }

    fn prepare(&self, lease: &Lease, proposals: &[Submission]) -> Result<Vec<DocumentEdit>> {
        let (home, access) = self.binding(&lease.binding)?;
        documents::prepare(&home, access, proposals)
    }

    fn release(&self, lease: &Lease) {
        let voters = lease.members.iter().cloned().collect();
        let _ = self.exchange(
            &lease.binding,
            &Request::Release {
                term: Term::from(lease),
            },
            &voters,
        );
    }

    fn published(&self, binding: &str, keys: &[String], oid: &str) -> Result<()> {
        // Only the service can make this call, after Git ancestry confirmation.
        let (home, access) = self.binding(binding)?;
        home.curator_record(
            binding,
            None,
            Record::Ballot,
            &access,
            |record: &mut Ballot| {
                record.published(keys, oid);
                Ok(((), true))
            },
        )
    }
}
