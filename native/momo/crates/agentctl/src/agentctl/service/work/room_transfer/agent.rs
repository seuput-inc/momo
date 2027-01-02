//! An agent can propose a move, never authorize it. Its own group turn
//! must finish before the desktop can capture an immutable owner preview.
use super::*;
use crate::agentctl::service::types::{ControlTab, RoomArgs};
use std::collections::BTreeSet;
use workers::Worker;

const TTL_MS: u64 = 10 * 60 * 1000;

pub(super) fn nonce() -> R<String> {
    let mut entropy = [0; 32];
    crate::sys::random(&mut entropy).map_err(|_| Fail::other("Could not create a transfer id."))?;
    Ok(momo_base::hex(&entropy))
}

fn changed() -> Fail {
    Fail::other("This transfer expired or changed. Preview it again.")
}

pub(super) struct Proposal {
    caller: String,
    plan: Plan,
    impact: Value,
    token: String,
    expires: u64,
    submitted: Option<String>,
    digest: Option<String>,
}

impl Proposal {
    fn view(&self) -> Value {
        let mut view = json!(self.plan);
        for key in [
            "name",
            "moving",
            "remoteMembers",
            "workers",
            "warnings",
            "blockers",
            "schedules",
        ] {
            view[key] = self.impact[key].clone();
        }
        view["source"] = json!("local");
        view["token"] = json!(self.token);
        view["expiresAt"] = json!(self.expires);
        view["ready"] = json!(self.digest.is_some());
        view
    }

    fn active(&self, now: u64) -> bool {
        active(self.expires, now)
    }
}

fn active(expires: u64, now: u64) -> bool {
    now < expires && expires - now <= TTL_MS
}

fn caller_key(caller: &ControlTab) -> String {
    super::super::rooms::version((
        &caller.tab_id,
        &caller.cwd,
        &caller.session_path,
        &caller.bot_chat_id,
        caller.session_generation,
    ))
}

impl AgentControl {
    fn proposed_plan(&self, room: &RoomRecord, args: &RoomArgs) -> R<Plan> {
        let target = args
            .target
            .clone()
            .ok_or_else(|| Fail::other("Select a paired target device id."))?;
        let mut paused = BTreeSet::new();
        let mut local = BTreeSet::new();
        let bots = self.bots().all().to_vec();
        let across = self.across();
        for id in &room.members {
            if let Some(bot) = bots.iter().find(|b| b.id == *id) {
                local.insert(id.clone());
                if bot.paused {
                    paused.insert(id.clone());
                }
            } else if let Some((_, _, row)) =
                across.copies.bot_rows().find(|(_, _, r)| r["id"] == *id)
                && row["paused"] == true
            {
                paused.insert(id.clone());
            }
        }
        let move_bots = if let Some(ids) = &args.move_bots {
            let selected: BTreeSet<_> = ids.iter().cloned().collect();
            if ids.len() != selected.len() || !selected.is_subset(&local) {
                return fail("Select each moving local member once by id.");
            }
            selected
        } else {
            local
        };
        let eligible = |id: &str| move_bots.contains(id) && !paused.contains(id);
        let leader = args
            .leader
            .clone()
            .or_else(|| {
                room.reply_mode
                    .strip_prefix("bot:")
                    .filter(|id| eligible(id))
                    .map(str::to_owned)
            })
            .or_else(|| room.members.iter().find(|id| eligible(id)).cloned())
            .ok_or_else(|| Fail::other("Choose an active moving leader."))?;
        if !eligible(&leader) {
            return fail("Choose an active moving leader.");
        }
        let plan = Plan {
            id: room.id.clone(),
            target,
            leader,
            move_bots,
            paused,
            mapping: room
                .members
                .iter()
                .map(|id| (id.clone(), id.clone()))
                .collect(),
            projects: args.projects.clone().unwrap_or_default(),
            roles: Default::default(),
            release: vec![],
        };
        plan.check(&room.members)?;
        Ok(plan)
    }

    async fn move_impact(&self, room: &RoomRecord, plan: &Plan) -> R<Value> {
        plan.check(&room.members)?;
        let roster = self.transfer_roster(plan, None)?;
        self.reconcile_worker_exits(Some(&plan.move_bots)).await;
        self.reconcile_remote_workers(None, Some(&plan.move_bots));
        let workers = self.transfer_workers(plan)?;
        let mut impact = self.inspect_move(plan, &room.name, vec![], vec![]).await?;
        if impact["blockers"] == json!([])
            && (!impact["expected"].as_str().is_some_and(link::digest)
                || (!workers.is_empty() && impact["workerResume"] != true))
        {
            return fail("Update Momo on the destination before requesting this move.");
        }
        self.impact_members(room, plan, &mut impact)?;
        impact["roster"] = json!(roster);
        impact["created"] = json!(room.created_at);
        impact["members"] = json!(room.members);
        impact["mode"] = json!(room.reply_mode);
        impact["name"] = json!(room.name);
        impact["workers"] = json!(workers);
        Ok(impact)
    }

    fn impact_members(&self, room: &RoomRecord, plan: &Plan, impact: &mut Value) -> R<()> {
        let mut moving = vec![];
        let mut remote = vec![];
        for member in self.room_members_of(room) {
            if plan.move_bots.contains(&member.id) {
                moving.push(json!({"id":member.id,"name":member.name}));
            } else {
                remote.push(json!({"id":member.id,"name":member.name,"device":member.device.as_deref().unwrap_or("local")}));
            }
        }
        if impact["blockers"] == json!([])
            && (moving.len() != plan.move_bots.len()
                || moving.len() + remote.len() != room.members.len())
        {
            return Err(changed());
        }
        impact["moving"] = json!(moving);
        impact["remoteMembers"] = json!(remote);
        Ok(())
    }

    pub(in crate::agentctl::service::work) async fn agent_room_transfer(
        &self,
        caller: &ControlTab,
        room: &RoomRecord,
        args: &RoomArgs,
    ) -> R<String> {
        let mut pending = self.transfers.proposal.try_lock().map_err(|_| busy())?;
        let now = crate::clock::wall_ms();
        if pending.as_ref().is_some_and(|p| !p.active(now)) {
            *pending = None;
        }
        if args.action == "apply" {
            let proposal = pending
                .as_mut()
                .filter(|p| {
                    p.submitted.is_none()
                        && p.caller == caller_key(caller)
                        && p.plan.id == room.id
                        && args.token.as_deref() == Some(p.token.as_str())
                })
                .ok_or_else(changed)?;
            let owner = self.transfers.owner.try_lock().map_err(|_| busy())?;
            if proposal.impact != self.move_impact(room, &proposal.plan).await?
                || self.transfer_room_for(caller, &room.id)? != *room
                || !proposal.active(crate::clock::wall_ms())
            {
                *pending = None;
                return Err(changed());
            }
            proposal.token = nonce()?;
            proposal.submitted = Some(proposal.token.clone());
            drop(owner);
            drop(pending);
            self.bots_changed();
            return Ok(json!({"phase":"awaitingOwner","instruction":"Finish this turn. The owner must approve on the source desktop before anything moves."}).to_string());
        }
        if args.action != "preview"
            || pending
                .as_ref()
                .is_some_and(|p| p.submitted.is_some() || p.caller != caller_key(caller))
        {
            return Err(busy());
        }
        *pending = None;
        let _owner = self.transfers.owner.try_lock().map_err(|_| busy())?;
        if self
            .transfers
            .store
            .load::<Attempt>(OUTGOING)?
            .is_some_and(|a| a.phase == Phase::Pending)
        {
            return Err(busy());
        }
        let plan = self.proposed_plan(room, args)?;
        let impact = match self.move_impact(room, &plan).await {
            Ok(report) => report,
            Err(error) => {
                let mut blocked = json!({
                    "phase":"preview", "name":room.name, "source":"local", "target":plan.target,
                    "token":"", "blockers":[error.message()], "moveBots":plan.move_bots,
                    "workers":[], "warnings":[]
                });
                self.impact_members(room, &plan, &mut blocked)?;
                return Ok(blocked.to_string());
            }
        };
        let mut proposal = Proposal {
            caller: caller_key(caller),
            plan,
            impact,
            token: String::new(),
            expires: now + TTL_MS,
            submitted: None,
            digest: None,
        };
        let mut view = proposal.view();
        view["phase"] = json!("preview");
        view["requiredProjects"] = proposal.impact["projects"].clone();
        if proposal.impact["blockers"] == json!([]) {
            proposal.token = nonce()?;
            view["token"] = json!(proposal.token);
            *pending = Some(proposal);
        }
        Ok(view.to_string())
    }

    pub(super) async fn owner_offer(&self, ctx: &IpcContext, request: &Value) -> R<Value> {
        let mut pending = self.transfers.proposal.lock().await;
        if pending
            .as_ref()
            .is_some_and(|p| !p.active(crate::clock::wall_ms()))
        {
            *pending = None;
        }
        let step = &request["step"];
        let Some(p) = pending.as_mut().filter(|p| p.submitted.is_some()) else {
            return if step == "approval" {
                Ok(json!({}))
            } else {
                Err(changed())
            };
        };
        if step == "deny"
            && (request["token"] == p.token || request["token"].as_str() == p.submitted.as_deref())
        {
            *pending = None;
            drop(pending);
            self.bots_changed();
            return Ok(json!({}));
        }
        if step == "approval" && p.digest.is_some() {
            return Ok(json!({"roomApproval":p.view()}));
        }
        let mut owner = self.transfers.owner.try_lock().map_err(|_| busy())?;
        if self
            .transfers
            .store
            .load::<Attempt>(OUTGOING)?
            .is_some_and(|a| a.phase == Phase::Pending)
        {
            return Err(busy());
        }
        if step == "approval" {
            let room = self
                .rooms()
                .all()
                .iter()
                .find(|r| r.id == p.plan.id)
                .cloned()
                .ok_or_else(changed)?;
            if room.open_turns(None).next().is_some()
                || self
                    .host
                    .state()
                    .tabs
                    .iter()
                    .any(|t| t.busy && caller_key(t) == p.caller)
            {
                return Ok(json!({"roomApproval":p.view()}));
            }
            match self.review_proposal(ctx, p).await {
                Ok(digest) => {
                    p.digest = Some(digest);
                    p.token = nonce()?;
                }
                Err(error) => {
                    let mut view = p.view();
                    view["blockers"] = json!([error.message()]);
                    return Ok(json!({"roomApproval":view}));
                }
            }
            return Ok(json!({"roomApproval":p.view()}));
        }
        if step != "approve" || request["token"] != p.token || p.digest.is_none() {
            return Err(changed());
        }
        let proposal = pending.take().expect("verified owner proposal");
        drop(pending);
        *owner = None;
        self.bots_changed();
        if Some(self.review_proposal(ctx, &proposal).await?) != proposal.digest
            || !proposal.active(crate::clock::wall_ms())
        {
            return Err(changed());
        }
        self.apply_approved(ctx, proposal).await
    }

    async fn review_proposal(&self, ctx: &IpcContext, p: &Proposal) -> R<String> {
        let room = self.transfer_source(&p.plan)?;
        if self.move_impact(&room, &p.plan).await? != p.impact {
            return Err(changed());
        }
        let workers: Vec<Worker> = decode(p.impact["workers"].clone())?;
        self.review_digest(ctx, &p.plan, &workers).await
    }

    async fn apply_approved(&self, ctx: &IpcContext, p: Proposal) -> R<Value> {
        let workers: Vec<Worker> = decode(p.impact["workers"].clone())?;
        let mut attempt = Attempt {
            plan: p.plan,
            token: p.token,
            name: decode(p.impact["name"].clone())?,
            digest: p.digest.ok_or_else(changed)?,
            expected: decode(p.impact["expected"].clone())?,
            phase: Phase::Pending,
            fenced: false,
            pausing: !workers.is_empty(),
            workers,
        };
        *self.transfers.preparing.relock() = Some(attempt.clone());
        let _guard = Preparing(&self.transfers);
        if attempt.pausing {
            // A crash before staging leaves an explicit, source-only recovery record.
            self.transfers.store.save(OUTGOING, &attempt)?;
        }
        if let Err(error) = self.stage_approved(ctx, &mut attempt).await {
            if attempt.pausing {
                self.cancel_pause(&mut attempt).await?;
            }
            return Err(error);
        }
        self.continue_transfer(attempt, false).await
    }

    async fn stage_approved(&self, ctx: &IpcContext, a: &mut Attempt) -> R<()> {
        if a.pausing {
            self.pause_transfer_workers(&a.workers, &a.token).await?;
            if self.review_digest(ctx, &a.plan, &a.workers).await? != a.digest {
                return Err(changed());
            }
            self.verify_paused_workers(&a.workers, &a.token)?;
        }
        let bytes = self.capture(ctx, &a.plan).await?;
        let digest = momo_base::sha256_hex(&bytes);
        if !a.pausing && digest != a.digest {
            return Err(changed());
        }
        if a.pausing {
            self.verify_paused_workers(&a.workers, &a.token)?;
            if self.review_digest(ctx, &a.plan, &a.workers).await? != a.digest {
                return Err(changed());
            }
        }
        a.digest = digest;
        let (expected, _) = self.offer_snapshot(a).await?;
        if expected != a.expected {
            return Err(changed());
        }
        // A review fingerprint can never authorize staging. Only confirm the full snapshot.
        let mut prepared = a.clone();
        prepared.pausing = false;
        *self.transfers.preparing.relock() = Some(prepared);
        self.stage_snapshot(ctx, a, &bytes).await?;
        a.pausing = false;
        self.transfers.store.save(OUTGOING, a)
    }

    pub(super) async fn cancel_pause(&self, a: &mut Attempt) -> R<()> {
        self.rollback_transfer_workers(&a.workers, &a.token).await?;
        a.pausing = false;
        a.phase = Phase::Aborted;
        self.transfers.store.save(OUTGOING, a)?;
        self.bots_changed();
        Ok(())
    }
}

#[test]
fn transfer_1448_approval_expires_and_a_clock_rollback_does_not_extend_it() {
    let end = TTL_MS + 20;
    assert!(active(end, 20));
    assert!(!active(end, 19));
    assert!(active(end, end - 1));
    assert!(!active(end, end));
    assert!(!active(end, end + 1));
}
