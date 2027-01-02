//! Native owner only. Preview stays read-only. After confirmation, stage and verify on
//! the paired computer, save the source snapshot, then fence the source *before* any
//! activation request. A lost answer is not permission to re-enable the source. Only
//! a durable refusal from the same peer permits rollback. No background retry starts bots.

mod agent;
mod conversations;
mod data;
mod link;
mod plan;
mod preflight;
mod registration;
mod store;
mod workers;

use crate::relock::Relock;
use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::super::AgentControl;
use super::super::fail::{Fail, R, fail};
use crate::agentctl::journal::items::transfer::Binding;
use crate::agentctl::journal::rooms::{RoomRecord, RoomTransfer, Rooms};
use crate::ipc::IpcContext;
use plan::Plan;
use store::Store;

const OUTGOING: &str = "outgoing.json";

pub(in crate::agentctl::service) struct Transfers {
    store: Store,
    #[cfg(test)]
    pub(super) interrupt: std::sync::Mutex<Option<&'static str>>,
    #[cfg(all(test, unix))]
    pub(super) fail_sync: std::sync::Mutex<Option<&'static str>>,
    owner: Mutex<Option<Attempt>>,
    proposal: Mutex<Option<agent::Proposal>>,
    inspecting: std::sync::Mutex<Option<preflight::Inspection>>,
    preparing: std::sync::Mutex<Option<Attempt>>,
    incoming: Mutex<HashMap<String, Offer>>,
}

impl Transfers {
    #[cfg(test)]
    fn checkpoint(&self, point: &str) -> R<()> {
        let mut stop = self.interrupt.lock().unwrap();
        if *stop == Some(point) {
            *stop = None;
            return fail("Simulated shutdown");
        }
        Ok(())
    }

    pub(in crate::agentctl::service) fn new(items: Option<&Path>) -> Self {
        Self {
            store: Store::new(items),
            #[cfg(test)]
            interrupt: Default::default(),
            #[cfg(all(test, unix))]
            fail_sync: Default::default(),
            owner: Mutex::default(),
            proposal: Mutex::default(),
            inspecting: Default::default(),
            preparing: Default::default(),
            incoming: Mutex::default(),
        }
    }
}

// A transfer can upload only the bytes previewed by this peer. Keep one incomplete
// upload per computer. A restart discards it before any source-side changes.
struct Offer {
    token: String,
    digest: String,
    expected: String,
    upload: Option<link::Upload>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Attempt {
    plan: Plan,
    token: String,
    name: String,
    digest: String,
    /// Fingerprint of the destination's exact release plan and roster.
    expected: String,
    phase: Phase,
    fenced: bool,
    #[serde(default)]
    pausing: bool,
    #[serde(default)]
    workers: Vec<workers::Worker>,
}

impl Attempt {
    fn ownership(&self) -> crate::agentctl::journal::ownership::Claim {
        registration::claim(&self.plan, &self.plan.target, &self.token, &self.digest)
    }
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Pending,
    Moved,
    Aborted,
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> R<T> {
    serde_json::from_value(value).map_err(|_| Fail::other("Invalid group transfer request."))
}

struct Preparing<'a>(&'a Transfers);
impl Drop for Preparing<'_> {
    fn drop(&mut self) {
        self.0.preparing.relock().take();
    }
}

impl AgentControl {
    pub(super) fn room_writable(&self, id: &str) -> R<()> {
        if self
            .transfers
            .preparing
            .relock()
            .as_ref()
            .is_some_and(|a| a.plan.id == id)
        {
            return Err(busy());
        }
        Ok(())
    }
}

fn busy() -> Fail {
    Fail::other("A group transfer is already in progress. Retry after it finishes.")
}

impl AgentControl {
    #[cfg(test)]
    pub(crate) async fn room_transfer(&self, request: Value) -> R<Value> {
        let ctx = IpcContext {
            caller: decode(json!({"key":"fixture","window":1}))?,
            user_data: self
                .rooms()
                .files()
                .and_then(|p| p.parent().map(Path::to_owned)),
        };
        self.room_transfer_at(&ctx, request).await
    }

    pub(crate) async fn room_transfer_at(&self, ctx: &IpcContext, mut request: Value) -> R<Value> {
        if ctx.caller.desktop_window().is_none() {
            return fail("Open this computer’s desktop window.");
        }
        if matches!(
            request["step"].as_str(),
            Some("approval" | "approve" | "deny")
        ) {
            return Box::pin(self.owner_offer(ctx, &request)).await;
        }
        if request["step"] == "archive" {
            return self.transfer_archive(request["id"].as_str().unwrap_or_default());
        }
        let mut preview = self.transfers.owner.try_lock().map_err(|_| busy())?;
        let store = &self.transfers.store;
        let saved: Option<Attempt> = store.load(OUTGOING)?;
        let step = request["step"].take();
        if step == "status" {
            let mut state = self.bots_state();
            state["roomTransfers"] = Value::Array(
                saved
                    .iter()
                    .filter(|a| a.phase == Phase::Pending)
                    .map(|a| {
                        let mut info = json!(a.plan);
                        if a.fenced
                            && !a.plan.move_bots.is_empty()
                            && registration::sealed(&self.bots(), &a.ownership()).unwrap_or(false)
                        {
                            info["sealed"] = json!(true);
                        }
                        info["name"] = json!(a.name);
                        info["token"] = json!(a.token);
                        info
                    })
                    .collect(),
            );
            return Ok(state);
        }
        let token = request["token"].take();
        if matches!(step.as_str(), Some("resume" | "abort")) {
            request.as_object_mut().map(|map| map.remove("name"));
        }
        let fields = request
            .as_object_mut()
            .ok_or_else(|| Fail::other("Invalid transfer."))?;
        for key in ["action", "step", "token"] {
            fields.remove(key);
        }
        if step == "preview" {
            *preview = None;
        }
        let plan: Plan = decode(request)?;
        if let Some(mut attempt) = saved {
            if token == attempt.token
                && plan == attempt.plan
                && matches!(step.as_str(), Some("commit" | "resume" | "abort"))
            {
                if attempt.pausing {
                    self.cancel_pause(&mut attempt).await?;
                }
                if attempt.phase == Phase::Pending && step != "abort" && !attempt.fenced {
                    if self.rooms().all().iter().any(|r| r.id == plan.id) {
                        // The source still exists. Revalidate the whole approved snapshot.
                        *self.transfers.preparing.relock() = Some(attempt.clone());
                        let _preparing = Preparing(&self.transfers);
                        if momo_base::sha256_hex(&self.capture(ctx, &plan).await?) != attempt.digest
                        {
                            return fail(
                                "The original group changed. Cancel this transfer and preview again.",
                            );
                        }
                        return self.continue_transfer(attempt, false).await;
                    }
                    // A parked room alone cannot prove Home, memory and pause
                    // settings stayed frozen. Only a completed seal can.
                    if !plan.move_bots.is_empty()
                        && !registration::sealed(&self.bots(), &attempt.ownership())?
                    {
                        return fail(
                            "Bot sealing was interrupted. Restore the source and preview again.",
                        );
                    }
                }
                return self.continue_transfer(attempt, step == "abort").await;
            }
            if attempt.phase == Phase::Pending {
                return Err(busy());
            }
        }
        if step == "preview" {
            if !plan.move_bots.is_empty() {
                let mut state = self.bots_state();
                state["roomTransfer"] = match self.ownership_preview(ctx, &plan).await {
                    Ok(mut report) => {
                        if report["blockers"] == json!([]) {
                            match self.preview_transfer(ctx, plan).await {
                                Ok((attempt, warnings)) => {
                                    report["token"] = json!(attempt.token);
                                    report["warnings"]
                                        .as_array_mut()
                                        .unwrap()
                                        .extend(warnings.into_iter().map(Value::String));
                                    *preview = Some(attempt);
                                }
                                Err(error) => report["blockers"] = json!([error.message()]),
                            }
                        }
                        report
                    }
                    Err(error) => {
                        json!({"phase":"preview","token":"","warnings":[],"blockers":[error.message()]})
                    }
                };
                return Ok(state);
            }
            let result = self.preview_transfer(ctx, plan).await;
            let mut state = self.bots_state();
            match result {
                Ok((attempt, warnings)) => {
                    state["roomTransfer"] = json!({"phase":"preview","token":attempt.token,"warnings":warnings,"blockers":[]});
                    *preview = Some(attempt);
                }
                Err(error) => {
                    state["roomTransfer"] = json!({"phase":"preview","token":"","warnings":[],"blockers":[error.message()]});
                }
            }
            return Ok(state);
        }
        let Some(attempt) = preview
            .as_ref()
            .filter(|a| a.plan == plan && token == a.token && step == "commit")
        else {
            return fail("Preview the exact group transfer before confirming.");
        };
        *self.transfers.preparing.relock() = Some(attempt.clone());
        let _preparing = Preparing(&self.transfers);
        let bytes = self.capture(ctx, &plan).await?;
        if momo_base::sha256_hex(&bytes) != attempt.digest {
            return fail("The source changed. Preview the group again.");
        }
        self.stage_snapshot(ctx, attempt, &bytes).await?;
        let attempt = preview.take().expect("checked preview");
        store.save(OUTGOING, &attempt)?;
        self.continue_transfer(attempt, false).await
    }

    async fn stage_snapshot(&self, ctx: &IpcContext, attempt: &Attempt, bytes: &[u8]) -> R<()> {
        let plan = &attempt.plan;
        self.send_snapshot(&plan.target, &attempt.token, bytes)
            .await?;
        let ack = self
            .transfer_rpc(
                &plan.target,
                &attempt.token,
                json!({
                    "step":"stage","expected":attempt.expected, "digest":attempt.digest
                }),
            )
            .await?;
        if ack["staged"] != attempt.digest
            || (!attempt.workers.is_empty()
                && ack["workerReceipt"] != super::rooms::version(&attempt.workers))
        {
            return fail("The destination did not verify the group snapshot.");
        }
        // No await between the final comparison, the recovery record and the source fence.
        if self.capture(ctx, plan).await? != bytes {
            return fail("The source changed during transfer. Preview the group again.");
        }
        self.transfers.store.archive(bytes)?;
        Ok(())
    }

    async fn preview_transfer(&self, ctx: &IpcContext, plan: Plan) -> R<(Attempt, Vec<String>)> {
        let room = self.transfer_source(&plan)?;
        let digest = momo_base::sha256_hex(&self.capture(ctx, &plan).await?);
        let mut attempt = Attempt {
            plan,
            digest,
            token: agent::nonce()?,
            name: room.name,
            expected: String::new(),
            phase: Phase::Pending,
            fenced: false,
            pausing: false,
            workers: vec![],
        };
        let (expected, warnings) = self.offer_snapshot(&attempt).await?;
        attempt.expected = expected;
        Ok((attempt, warnings))
    }

    async fn offer_snapshot(&self, attempt: &Attempt) -> R<(String, Vec<String>)> {
        let response = self
            .transfer_rpc(
                &attempt.plan.target,
                &attempt.token,
                json!({
                    "step":"preview","plan":attempt.plan,"name":attempt.name,"digest":attempt.digest
                }),
            )
            .await?;
        let expected = response["expected"]
            .as_str()
            .filter(|hash| link::digest(hash))
            .ok_or_else(|| Fail::other("The destination did not confirm the preview."))?
            .to_owned();
        if !attempt.workers.is_empty() && response["workerResume"] != true {
            return fail("Update Momo on the destination before moving active workers.");
        }
        Ok((expected, decode(response["warnings"].clone())?))
    }

    async fn continue_transfer(&self, mut attempt: Attempt, abort: bool) -> R<Value> {
        let mut warnings = vec![];
        if attempt.phase == Phase::Pending {
            match self.resolve(&mut attempt, abort).await {
                Ok(phase) => {
                    attempt.phase = phase;
                    self.transfers.store.save(OUTGOING, &attempt)?;
                }
                Err(error) => warnings.push(error.message()),
            }
        }
        let mut state = self.bots_state();
        if attempt.phase == Phase::Moved {
            state["madeRoom"] = json!({"id":attempt.plan.id,"device":attempt.plan.target});
        }
        state["roomTransfer"] =
            json!({"phase":attempt.phase,"token":attempt.token,"warnings":warnings,"blockers":[]});
        Ok(state)
    }

    async fn resolve(&self, attempt: &mut Attempt, abort: bool) -> R<Phase> {
        let bytes = self.transfers.store.snapshot(&attempt.digest)?;
        if !abort {
            if attempt.fenced {
                if !self.confirm_parked(attempt, &bytes)? {
                    return fail("The original group is no longer parked.");
                }
                if let Err(blocked) = self.check_transfer_work(&attempt.plan, false) {
                    // New work forbids a fresh activation. A lost reply may still
                    // hide an earlier commit, so ask only for its exact receipt.
                    let result = self
                        .transfer_rpc(
                            &attempt.plan.target,
                            &attempt.token,
                            json!({"step":"published","digest":attempt.digest}),
                        )
                        .await?;
                    return if result["published"] == true {
                        Ok(Phase::Moved)
                    } else {
                        Err(blocked)
                    };
                }
            } else {
                self.pause_owned_schedules(attempt, &bytes).await?;
                self.fence(attempt, &bytes)?;
            }
            attempt.fenced = true;
            self.transfers.store.save(OUTGOING, attempt)?;
            self.bots_changed();
        }
        let result = self
            .transfer_rpc(
                &attempt.plan.target,
                &attempt.token,
                json!({
                    "step":if abort {"abort"} else {"activate"}, "digest":attempt.digest
                }),
            )
            .await?;
        match result["phase"].as_str() {
            Some("moved") => Ok(Phase::Moved),
            Some("aborted") if abort => {
                if attempt.fenced || !self.rooms().all().iter().any(|r| r.id == attempt.plan.id) {
                    self.restore(attempt, &bytes)?;
                    #[cfg(test)]
                    self.transfers.checkpoint("restored")?;
                }
                self.resume_transfer_workers(&attempt.workers, &attempt.token, None)?;
                self.bots_changed();
                Ok(Phase::Aborted)
            }
            _ => fail("The transfer is still pending. Retry on this computer."),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    #[serde(default)]
    workers: Vec<workers::Worker>,
    // Local records produced by the receiving stores, never supplied by a peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    registry: Option<registration::Pending>,
    binding: Option<Binding>,
    digest: String,
    expected: String,
    phase: Decision,
}

#[derive(Serialize, Deserialize, PartialEq)]
enum Decision {
    Staged,
    // File installation is idempotent. No room write has been attempted yet.
    Installing,
    // Once this decision is durable only a positive journal receipt can finish it.
    Publishing,
    Moved,
    Aborted,
}

// transfer_applied checks the persisted journal against the locked in-memory
// view. Neither a room alone nor a receipt alone is a publication decision.
fn publication_applied(rooms: &Rooms, staged: &RoomTransfer) -> R<bool> {
    let applied = rooms.transfer_applied(staged).map_err(Fail::other)?;
    if rooms.all().iter().any(|room| room.id == staged.source().id) != applied {
        return fail("The destination group and publication receipt disagree.");
    }
    Ok(applied)
}

impl AgentControl {
    /// Only bots_from supplies the authenticated peer. No device or file path from
    /// the request can select a different computer's upload or decision.
    pub(super) async fn receive_transfer(&self, request: Value, peer: &str) -> R<Value> {
        let token = link::check(&request, peer)?;
        if request["step"] == "requirements" {
            let digest = momo_base::sha256_hex(request["payload"].to_string().as_bytes());
            let proof = self
                .transfer_rpc(peer, &token, json!({"step":"checking","digest":digest}))
                .await?;
            if proof["checking"] != true {
                return fail("Start the preview on the original computer.");
            }
        }
        let mut workers = vec![];
        if request["step"] == "stage" {
            let proof = self
                .transfer_rpc(
                    peer,
                    &token,
                    json!({
                        "step":"confirmed","digest":request["digest"],"expected":request["expected"]
                    }),
                )
                .await?;
            if proof["confirmed"] != true {
                return fail("Only the owner can stage the approved group.");
            }
            if let Some(list) = proof.get("workers") {
                workers = decode(list.clone())?;
            }
        }
        if request["step"] == "activate" {
            // The link tells us who sent this, not whether that computer's owner
            // approved this exact snapshot and has fenced its old room.
            let proof = self
                .transfer_rpc(
                    peer,
                    &token,
                    json!({"step":"attest","digest":request["digest"]}),
                )
                .await?;
            if proof["fenced"] != true {
                return fail("The original owner has not confirmed the switch.");
            }
        }
        let control = self.clone();
        let peer = peer.to_owned();
        tokio::task::spawn_blocking(move || control.receive_part(request, &peer, workers))
            .await
            .map_err(|_| Fail::other("Group transfer interrupted."))?
    }

    fn receive_part(&self, request: Value, peer: &str, workers: Vec<workers::Worker>) -> R<Value> {
        let token = link::check(&request, peer)?;
        if request["step"] == "checking" {
            let checking = self
                .transfers
                .inspecting
                .relock()
                .as_ref()
                .is_some_and(|inspection| inspection.matches(peer, &token, &request["digest"]));
            return Ok(link::reply(&token, json!({"checking":checking})));
        }
        if request["step"] == "confirmed" {
            let approved = self.transfers.preparing.relock();
            let confirmed = approved.as_ref().is_some_and(|a| {
                !a.pausing
                    && a.plan.target == peer
                    && a.token == token
                    && request["digest"] == a.digest
                    && request["expected"] == a.expected
            });
            let mut result = json!({"confirmed":confirmed});
            if let Some(a) = approved.as_ref().filter(|_| confirmed) {
                result["workers"] = json!(a.workers);
            }
            return Ok(link::reply(&token, result));
        }
        if request["step"] == "attest" {
            let approved: Attempt = self
                .transfers
                .store
                .load::<Attempt>(OUTGOING)?
                .filter(|a| {
                    !a.pausing
                        && a.fenced
                        && a.phase == Phase::Pending
                        && a.plan.target == peer
                        && a.token == token
                        && request["digest"] == a.digest
                })
                .ok_or_else(|| Fail::other("No owner confirmation for this group."))?;
            let bytes = self.transfers.store.snapshot(&approved.digest)?;
            self.check_transfer_work(&approved.plan, false)?;
            let fenced = self.confirm_parked(&approved, &bytes)?;
            return Ok(link::reply(&token, json!({"fenced":fenced})));
        }
        let mut uploads = self.transfers.incoming.try_lock().map_err(|_| busy())?;
        let key = format!(
            "{}.json",
            momo_base::sha256_hex(json!([peer, token]).to_string().as_bytes())
        );
        let store = &self.transfers.store;
        let step = request["step"].as_str().unwrap_or_default();
        let offer = || Fail::other("Preview the group on both computers again.");
        let result = match step {
            "requirements" => self.check_requirements(peer, &request)?,
            "preview" => {
                let plan: Plan = decode(request["plan"].clone())?;
                let room = self
                    .across()
                    .copies
                    .room(peer, &plan.id)
                    .cloned()
                    .ok_or_else(|| {
                        Fail::other("Refresh the source computer's groups and retry.")
                    })?;
                self.check_shared_source(&plan, &room)?;
                let name = room["name"]
                    .as_str()
                    .filter(|_| room["name"] == request["name"])
                    .ok_or_else(|| {
                        Fail::other("The source group changed. Refresh it and retry.")
                    })?;
                let (expected, warnings) = self.destination(peer, &plan, name)?;
                let digest = request["digest"]
                    .as_str()
                    .filter(|d| link::digest(d))
                    .ok_or_else(offer)?;
                uploads.insert(
                    peer.into(),
                    Offer {
                        token: token.clone(),
                        digest: digest.into(),
                        expected: expected.clone(),
                        upload: None,
                    },
                );
                json!({"expected":expected,"warnings":warnings,"workerResume":true})
            }
            "begin" => {
                let held = uploads
                    .get_mut(peer)
                    .filter(|held| held.token == token && request["digest"] == held.digest)
                    .ok_or_else(offer)?;
                held.upload = Some(link::Upload::begin(&token, &request)?);
                json!({})
            }
            "part" => {
                uploads
                    .get_mut(peer)
                    .and_then(|held| held.upload.as_mut())
                    .ok_or_else(|| Fail::other("Start the transfer again."))?
                    .append(&token, &request)?;
                json!({})
            }
            "stage" => {
                let held = uploads
                    .get_mut(peer)
                    .filter(|held| {
                        held.token == token
                            && request["expected"] == held.expected
                            && request["digest"] == held.digest
                    })
                    .ok_or_else(offer)?;
                let bytes = held.upload.take().ok_or_else(offer)?.finish(&token)?;
                let expected = held.expected.as_str();
                let rooms = self.verify(peer, &bytes, expected, None)?;
                #[cfg(all(test, unix))]
                self.before_transfer_write("snapshot");
                let digest = store.archive(&bytes)?;
                let directory = store.directory(&key)?;
                #[cfg(all(test, unix))]
                self.before_transfer_write("plan");
                rooms.stage(&directory).map_err(Fail::other)?;
                #[cfg(all(test, unix))]
                self.before_transfer_write("board");
                let (binding, registry) = self.stage_records(&directory, peer, &token, &bytes)?;
                #[cfg(all(test, unix))]
                self.before_transfer_write("staged");
                if !workers.is_empty()
                    && !registry
                        .as_ref()
                        .is_some_and(|r| workers.iter().all(|w| r.claim.bots.contains(&w.bot)))
                {
                    return fail("Worker recovery does not match the moving bots.");
                }
                let worker_receipt = super::rooms::version(&workers);
                match store.load::<Receipt>(&key)? {
                    None => store.save(
                        &key,
                        &Receipt {
                            workers,
                            registry,
                            binding,
                            digest: digest.clone(),
                            expected: expected.into(),
                            phase: Decision::Staged,
                        },
                    )?,
                    Some(old)
                        if old.workers == workers
                            && old.digest == digest
                            && old.expected == expected
                            && old.phase == Decision::Staged => {}
                    Some(_) => return fail("The transfer was already decided."),
                }
                json!({"staged":digest, "workerReceipt":worker_receipt})
            }
            "activate" | "abort" | "published" => {
                let mut receipt: Receipt = store
                    .load(&key)?
                    .filter(|r: &Receipt| request["digest"] == r.digest)
                    .ok_or_else(|| Fail::other("No matching staged transfer."))?;
                // The room and its journal receipt are one commit. A newer post
                // can change the room after this commit but before the reply.
                let staged = RoomTransfer::staged(&store.directory(&key)?).map_err(Fail::other)?;
                let applied = publication_applied(&self.rooms(), &staged)?;
                match (&receipt.phase, applied) {
                    (Decision::Publishing, true) => {
                        self.finish_registration(&receipt, peer, &token, &staged)?;
                        self.resume_transfer_workers(&receipt.workers, &token, Some(peer))?;
                        receipt.phase = Decision::Moved;
                        store.save(&key, &receipt)?;
                        self.bots_changed();
                    }
                    (Decision::Publishing | Decision::Moved, false) => {
                        // An older writer can drop a private receipt. Even if the
                        // group is also missing, do not replay an uncertain commit.
                        return fail(
                            "Cannot verify publication. Both computers must keep the transfer pending.",
                        );
                    }
                    (Decision::Staged | Decision::Installing | Decision::Aborted, true) => {
                        return fail("The group and the transfer receipts disagree.");
                    }
                    (Decision::Staged | Decision::Installing | Decision::Aborted, false)
                    | (Decision::Moved, true) => {}
                }
                if step == "published" {
                    return Ok(link::reply(&token, json!({"published":applied})));
                }
                if step == "abort"
                    && matches!(receipt.phase, Decision::Staged | Decision::Installing)
                {
                    receipt.phase = Decision::Aborted;
                }
                if receipt.phase == Decision::Aborted {
                    // A prior directory sync may have failed after the rename. Reconfirm
                    // durability before ever authorizing a source to resume.
                    #[cfg(all(test, unix))]
                    self.before_transfer_write("aborted");
                    store.save(&key, &receipt)?;
                    if let Some(registry) = &receipt.registry {
                        registry.cancel(&self.bots(), peer, &token, &receipt.digest, &staged)?;
                        self.rollback_owned(registry)?;
                    }
                    if let Some(binding) = &receipt.binding {
                        #[cfg(all(test, unix))]
                        self.before_transfer_write("rollback");
                        crate::agentctl::journal::items::transfer::Archive::rollback(
                            &store.directory(&key)?,
                            &mut self.items(),
                            binding,
                        )
                        .map_err(|_| Fail::other("Could not close the staged board."))?;
                    }
                    json!({"phase":"aborted"})
                } else {
                    if receipt.phase != Decision::Moved {
                        if step == "abort" {
                            return fail("Publication has started. Resume the transfer to finish.");
                        }
                        let bytes = store.snapshot(&receipt.digest)?;
                        if self.verify(
                            peer,
                            &bytes,
                            &receipt.expected,
                            receipt.registry.as_ref(),
                        )? != staged
                        {
                            return fail("The destination group changed during staging.");
                        }
                        if receipt.phase == Decision::Staged {
                            receipt.phase = Decision::Installing;
                            #[cfg(all(test, unix))]
                            self.before_transfer_write("installing");
                            store.save(&key, &receipt)?;
                        }
                        if let Some(registry) = &receipt.registry {
                            registry.reserve(
                                &self.bots(),
                                peer,
                                &token,
                                &receipt.digest,
                                &staged,
                            )?;
                        }
                        self.install(peer, &key, &token, &bytes, &mut receipt)?;
                        #[cfg(test)]
                        self.transfers.checkpoint("published")?;
                        self.finish_registration(&receipt, peer, &token, &staged)?;
                        self.resume_transfer_workers(&receipt.workers, &token, Some(peer))?;
                        #[cfg(test)]
                        self.transfers.checkpoint("registered")?;
                        receipt.phase = Decision::Moved;
                        #[cfg(all(test, unix))]
                        self.before_transfer_write("moved");
                        store.save(&key, &receipt)?;
                        self.bots_changed();
                    }
                    json!({"phase":"moved"})
                }
            }
            _ => return fail("Unknown group transfer step."),
        };
        Ok(link::reply(&token, result))
    }
}
