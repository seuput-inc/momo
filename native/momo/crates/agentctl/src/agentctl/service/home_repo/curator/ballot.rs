//! All terms and ambiguous receipts are in the binding's existing local WAL.
//! A voter never relies on a peer's claim to have published an object.
use super::*;
use serde::{Deserialize, Serialize};

pub(super) const TERM_MS: u64 = 120_000;
pub(super) type Members = BTreeSet<String>;
pub(super) type Receipts = BTreeMap<String, BTreeSet<String>>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Round {
    pub head: String,
    pub members: Members,
    pub keys: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Term {
    pub generation: u64,
    pub token: String,
    pub expires: u64,
}

impl From<&Lease> for Term {
    fn from(lease: &Lease) -> Self {
        Self {
            generation: lease.generation,
            token: lease.token.clone(),
            expires: lease.expires_at,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    Inspect {
        round: Round,
    },
    Vote {
        round: Round,
        term: Term,
    },
    Fence {
        round: Round,
        term: Term,
        voters: Members,
        publish: bool,
    },
    Reserve {
        round: Round,
        term: Term,
        voters: Members,
        oid: String,
    },
    Release {
        term: Term,
    },
}

impl Request {
    pub fn round(&self) -> Option<&Round> {
        match self {
            Self::Inspect { round }
            | Self::Vote { round, .. }
            | Self::Fence { round, .. }
            | Self::Reserve { round, .. } => Some(round),
            Self::Release { .. } => None,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reply {
    pub generation: u64,
    pub previous: Members,
    pub receipts: Receipts,
}

#[derive(Serialize, Deserialize)]
struct Vote {
    actor: String,
    term: Term,
    round: Round,
    // A lone vote is not yet an elected curator. Older journals wait
    // for the next successful quorum check before naming the device.
    #[serde(default)]
    fenced: bool,
    reserved: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Ballot {
    generation: u64,
    members: Members,
    active: Option<Vote>,
    receipts: Receipts,
}

pub(super) fn digest(s: &str, length: usize) -> bool {
    s.len() == length
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn majority(members: &Members, voters: &Members) -> bool {
    members.is_empty() || members.intersection(voters).count() > members.len() / 2
}

impl Ballot {
    pub(super) fn active_actor(&self, now: u64) -> Option<(&str, &Members)> {
        let vote = self.active.as_ref()?;
        (vote.fenced && vote.term.expires > now).then_some((&vote.actor, &vote.round.members))
    }

    // actor comes from the authenticated link, never from the JSON body.
    pub fn answer(
        &mut self,
        actor: &str,
        roster: &Members,
        request: &Request,
        now: u64,
    ) -> Result<(Reply, bool)> {
        let mut reply = Reply {
            generation: self.generation,
            ..Default::default()
        };
        let Some(round) = request.round() else {
            let Request::Release { term } = request else {
                return Err(Error::Forbidden);
            };
            if self
                .active
                .as_ref()
                .is_some_and(|v| v.actor == actor && v.term == *term)
            {
                self.active = None;
                return Ok((reply, true));
            }
            return Ok((reply, false));
        };
        if !roster.contains(actor)
            || &round.members != roster
            || !digest(&round.head, 40)
            || round.keys.is_empty()
            || round.keys.len() > 10
            || !round.keys.iter().all(|k| digest(k, 64))
            || round.keys.iter().collect::<BTreeSet<_>>().len() != round.keys.len()
        {
            return Err(Error::CuratorBusy);
        }
        match request {
            Request::Inspect { .. } | Request::Vote { .. } => {
                // An existing group cannot shrink on loss of connectivity.
                // The candidate needs majorities of both configurations.
                reply.previous.clone_from(&self.members);
                for key in &round.keys {
                    if let Some(oids) = self.receipts.get(key) {
                        reply.receipts.insert(key.clone(), oids.clone());
                    }
                }
                let Request::Vote { term, .. } = request else {
                    return Ok((reply, false));
                };
                if let Some(vote) = &self.active
                    && vote.term.expires > now
                {
                    if vote.actor == actor && &vote.term == term && vote.round == *round {
                        return Ok((reply, false));
                    }
                    return Err(Error::CuratorBusy);
                }
                if term.generation <= self.generation
                    || term.generation > i64::MAX as u64
                    || !digest(&term.token, 64)
                    || term.expires <= now
                    || term.expires > now.saturating_add(TERM_MS)
                {
                    return Err(Error::CuratorBusy);
                }
                self.generation = term.generation;
                reply.generation = term.generation;
                self.active = Some(Vote {
                    actor: actor.into(),
                    term: term.clone(),
                    round: round.clone(),
                    fenced: false,
                    reserved: None,
                });
                Ok((reply, true))
            }
            Request::Fence { term, voters, .. } | Request::Reserve { term, voters, .. } => {
                let vote = self
                    .active
                    .as_mut()
                    .filter(|v| {
                        v.actor == actor
                            && v.term == *term
                            && v.round == *round
                            && term.expires > now
                    })
                    .ok_or(Error::CuratorBusy)?;
                if !voters.contains(actor)
                    || !voters.is_subset(roster)
                    || !majority(roster, voters)
                    || !majority(&self.members, voters)
                {
                    return Err(Error::CuratorBusy);
                }
                let mut changed = !vote.fenced;
                if let Request::Reserve { oid, .. } = request {
                    if !digest(oid, 40) || vote.reserved.as_ref().is_some_and(|id| id != oid) {
                        return Err(Error::CuratorBusy);
                    }
                    vote.reserved = Some(oid.clone());
                    for key in &round.keys {
                        self.receipts
                            .entry(key.clone())
                            .or_default()
                            .insert(oid.clone());
                    }
                    changed = true;
                }
                if matches!(request, Request::Fence { publish: true, .. })
                    && vote.reserved.is_none()
                {
                    return Err(Error::CuratorBusy);
                }
                vote.fenced = true;
                if &self.members != roster {
                    self.members.clone_from(roster);
                    changed = true;
                }
                Ok((reply, changed))
            }
            Request::Release { .. } => unreachable!(),
        }
    }

    pub fn published(&mut self, keys: &[String], oid: &str) {
        for key in keys {
            self.receipts
                .insert(key.clone(), BTreeSet::from([oid.to_owned()]));
        }
    }
}
