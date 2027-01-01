//! A registration is the complete allow-list for a bot move. Never deserialize a
//! peer's BotRecord or start the ordinary new-bot onboarding flow.
use super::super::{bot_move, items_feed, room_model, room_transfer_files};
use super::*;
use crate::agentctl::journal::{
    bots::{BotRecord, Bots, GroupModel},
    ownership::{Claim, Ledger, Phase as Ownership, Registration, ScheduleNotice},
};
use crate::agentctl::service::types::{Schedule, ScheduleResultsTo, SchedulesState};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Registrations = BTreeMap<String, Registration>;

fn belongs(bot: &BotRecord, schedule: &Schedule) -> bool {
    let draft = &schedule.draft;
    let session_of = |s: &str| bot.has_session(s) || bot.is_room_chat(s);
    items_feed::is_bot_schedule(bot, schedule)
        || draft.routine.as_ref().is_some_and(|r| r.bot == bot.id)
        || draft.wake_session.as_deref().is_some_and(session_of)
        || matches!(&draft.results_to,Some(ScheduleResultsTo::Session{session}) if session_of(session))
        || (schedule.device.is_none()
            && (bot_move::within(&draft.cwd, &bot.folder)
                || bot_move::watch_path(&mut draft.clone())
                    .is_some_and(|path| bot_move::within(path, &bot.folder))))
}

fn notices(bot: &BotRecord, state: &SchedulesState) -> R<Vec<ScheduleNotice>> {
    let mut notices = Vec::new();
    for schedule in state.schedules.iter().filter(|s| belongs(bot, s)) {
        if state
            .runs
            .iter()
            .any(|run| run.schedule_id == schedule.id && run.status == "running")
        {
            return fail(format!(
                "Wait for {}'s running schedule to finish.",
                bot.name
            ));
        }
        let next_ms = state
            .next_runs
            .get(&schedule.id)
            .and_then(Option::as_deref)
            .map(|time| {
                crate::clock::parse_iso(time)
                    .map(|n| n as i64)
                    .ok_or_else(|| Fail::other("Cannot verify the next scheduled time."))
            })
            .transpose()?;
        notices.push(ScheduleNotice {
            id: schedule.id.clone(),
            next_ms,
        });
    }
    notices.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(notices)
}

fn portable(
    bot: &BotRecord,
    managed: bool,
    model: &Value,
    servers: BTreeSet<String>,
    files: BTreeMap<String, String>,
    state: &SchedulesState,
) -> R<Registration> {
    if bot.moving.is_some() || bot.peer_create.is_some() || bot.undecided_reach() {
        return fail(format!("Finish setting up {} before moving it.", bot.name));
    }
    let unavailable = || {
        Fail::other(format!(
            "Select a concrete model and backend for {}.",
            bot.name
        ))
    };
    let backend = serde_json::from_value(model["backend"].clone()).map_err(|_| unavailable())?;
    let model_id = model["modelId"]
        .as_str()
        .filter(|id| crate::agent::concrete_model(id).is_some())
        .ok_or_else(unavailable)?;
    let group_model = GroupModel {
        sub_provider: model["subProvider"].as_str().map(str::to_owned),
        effort: model["effort"].as_str().map(str::to_owned),
    };
    Ok(Registration {
        name: bot.name.clone(),
        paused: bot.paused,
        avatar_color: bot.avatar_color.clone(),
        avatar_shape: bot.avatar_shape.clone(),
        backend,
        model: Some(model_id.into()),
        group_model: (group_model != GroupModel::default()).then_some(group_model),
        stale_days: bot.stale_days,
        auto_approve: bot.auto_approve,
        chat_approval: bot.chat_approval.clone(),
        reach: bot.reach.iter().cloned().collect(),
        all_paired: bot.all_paired == Some(true),
        host_mcp: Some(servers),
        project: (!managed).then(|| bot.folder.clone()),
        skill_projects: bot.skill_projects.iter().cloned().collect(),
        files,
        schedules: notices(bot, state)?,
    })
}

impl AgentControl {
    pub(super) async fn registrations(&self, plan: &Plan) -> R<Result<Registrations, Vec<String>>> {
        let (profile, bots, file) = {
            let registry = self.bots();
            (
                registry
                    .profile()
                    .ok_or_else(|| Fail::other("Open the local profile first."))?
                    .to_owned(),
                registry
                    .all()
                    .iter()
                    .filter(|bot| plan.move_bots.contains(&bot.id))
                    .cloned()
                    .collect::<Vec<_>>(),
                registry.schedules_file(),
            )
        };
        if bots.len() != plan.move_bots.len() {
            return fail("A moving bot is missing.");
        }
        let (inputs, mut issues) = tokio::task::spawn_blocking(move || {
            let mut issues = Vec::new();
            let mut inputs = Vec::new();
            for bot in bots {
                let files = room_transfer_files::inspect_files(
                    Path::new(&bot.folder),
                    &bot.name,
                    &mut issues,
                );
                inputs.push((bot, files));
            }
            (inputs, issues)
        })
        .await
        .map_err(|_| Fail::other("Bot file inspection interrupted."))?;
        if !issues.is_empty() {
            return Ok(Err(issues));
        }
        let state = match self.schedule_source(None) {
            Some(source) => source.state().await?,
            None if file.is_ok_and(|file| file.try_exists().ok() == Some(false)) => {
                Default::default()
            }
            None => return fail("This computer's schedules are still opening."),
        };
        let coordinator = room_model::own_coordinator(&profile);
        let mut registrations = BTreeMap::new();
        for (bot, files) in inputs {
            let folder = Path::new(&bot.folder);
            let managed = bot
                .managed_folder
                .unwrap_or_else(|| self.bots_root.as_deref() == folder.parent());
            let servers = match &bot.host_mcp {
                Some(names) => names.iter().cloned().collect(),
                None => self.transfer_servers(folder, None),
            };
            let model = room_model::runs_on(&bot, coordinator.as_ref()).unwrap_or(Value::Null);
            match portable(&bot, managed, &model, servers, files, &state) {
                Ok(record) => {
                    registrations.insert(bot.id, record);
                }
                Err(error) => issues.push(error.message()),
            }
        }
        if issues.is_empty() {
            Ok(Ok(registrations))
        } else {
            Ok(Err(issues))
        }
    }
}

/// Reconstruct only local, inert records. Session handles are filled by the Home
/// installer, never inherited from the sending account. Rebind only the two ends
/// of the existing pairing, preserving every other explicit restriction.
pub(super) fn incoming(
    id: &str,
    registration: &Registration,
    plan: &Plan,
    source: &str,
    folder: &Path,
    shown: &crate::routines::sidebar_projects::Listed,
) -> R<BotRecord> {
    if !plan.move_bots.contains(id)
        || plan.paused.contains(id) != registration.paused
        || source.is_empty()
        || source == plan.target
    {
        return fail("The bot's owner or pause state changed.");
    }
    let mut reach = registration.reach.clone();
    if reach.remove(&plan.target) {
        reach.insert(source.to_owned());
    }
    if !registration.all_paired && !reach.contains(source) {
        return fail("The original computer cannot reach this member after transfer.");
    }
    let resolve = |path: &str| {
        super::preflight::project(shown, &plan.projects, path, registration.paused)
            .map_err(Fail::other)
    };
    let project = registration
        .project
        .as_deref()
        .map(resolve)
        .transpose()?
        .flatten();
    let mut skills = BTreeSet::new();
    for label in &registration.skill_projects {
        if let Some(path) = resolve(label)? {
            skills.insert(path.to_string_lossy().into_owned());
        }
    }
    let folder = project.unwrap_or(folder);
    let servers = registration
        .host_mcp
        .as_ref()
        .ok_or_else(|| Fail::other("Missing source MCP scope."))?;
    Ok(BotRecord {
        id: id.into(),
        name: registration.name.clone(),
        paused: registration.paused,
        avatar_color: registration.avatar_color.clone(),
        avatar_shape: registration.avatar_shape.clone(),
        folder: folder
            .to_str()
            .ok_or_else(|| Fail::other("Invalid destination bot folder."))?
            .into(),
        managed_folder: Some(project.is_none()),
        needs_project: (registration.project.is_some() && project.is_none()
            || registration
                .skill_projects
                .iter()
                .any(|p| plan.projects.get(p) == Some(&None)))
        .then_some(true),
        backend: Some(registration.backend),
        model: registration.model.clone(),
        group_model: registration.group_model.clone(),
        stale_days: registration.stale_days,
        chat_approval: registration.chat_approval.clone(),
        auto_approve: registration.auto_approve,
        reach: reach.into_iter().collect(),
        all_paired: Some(registration.all_paired),
        host_mcp: Some(servers.iter().cloned().collect()),
        skill_projects: skills.into_iter().collect(),
        ..Default::default()
    })
}

fn ledger_error(_: std::io::Error) -> Fail {
    Fail::other("Cannot verify the durable bot ownership decision.")
}

fn profile(bots: &Bots) -> R<&Path> {
    bots.profile()
        .ok_or_else(|| Fail::other("No saved bot profile."))
}

pub(super) fn claim(plan: &Plan, peer: &str, token: &str, digest: &str) -> Claim {
    Claim {
        operation: token.into(),
        peer: peer.into(),
        room: plan.id.clone(),
        digest: digest.into(),
        bots: plan.move_bots.clone(),
    }
}

pub(super) fn seal(bots: &mut Bots, claim: &Claim) -> R<()> {
    let records = bots
        .all()
        .iter()
        .filter(|bot| claim.bots.contains(&bot.id))
        .cloned()
        .collect::<Vec<_>>();
    let records = if records.is_empty() {
        bots.fenced_records(claim)
    } else {
        records
    };
    let records = if records.is_empty() {
        bots.parked_records(claim).map_err(Fail::other)?
    } else {
        records
    };
    if records.len() != claim.bots.len() {
        return fail("The moving bot registry changed.");
    }
    let decision = Ledger::decide(profile(bots)?, claim, Ownership::Sealed);
    bots.refresh_ownership();
    decision.map_err(ledger_error)?;
    bots.park_owned(claim, &records).map_err(Fail::other)
}

pub(super) fn sealed(bots: &Bots, claim: &Claim) -> R<bool> {
    let ledger = Ledger::load(profile(bots)?).map_err(ledger_error)?;
    if !ledger
        .get(&claim.operation)
        .is_some_and(|entry| entry.claim == *claim && entry.phase == Ownership::Sealed)
        || !bots.fenced_records(claim).is_empty()
        || bots.all().iter().any(|bot| claim.bots.contains(&bot.id))
    {
        return Ok(false);
    }
    let records = bots.parked_records(claim).map_err(Fail::other)?;
    Ok(records.len() == claim.bots.len()
        && records.into_iter().map(|b| b.id).collect::<BTreeSet<_>>() == claim.bots)
}

/// Only after the receiver durably acknowledged cancellation. A seal write
/// can have succeeded just before the local registry write failed.
pub(super) fn restore(
    bots: &mut Bots,
    claim: &Claim,
    restore_room: impl FnOnce() -> R<()>,
) -> R<()> {
    let ledger = Ledger::load(profile(bots)?).map_err(ledger_error)?;
    let present = bots
        .all()
        .iter()
        .filter(|bot| claim.bots.contains(&bot.id))
        .count();
    match ledger.get(&claim.operation) {
        None if present == claim.bots.len() => return restore_room(),
        Some(entry) if entry.claim == *claim && entry.phase == Ownership::Restored => {
            // Outgoing may still say pending after a completed local restore.
            // Never replay later deletions or edits to either journal.
            if entry.registered == Some(true) {
                return Ok(());
            }
            // Legacy Restored preceded both writes. A missing bot could have
            // been deleted while the room was still parked.
            if present != claim.bots.len() {
                return fail("Cannot verify the previous source bot restoration.");
            }
        }
        Some(entry)
            if entry.claim == *claim && entry.phase == Ownership::Sealed && present == 0 =>
        {
            let fenced = bots.fenced_records(claim);
            if fenced.is_empty() {
                let records = bots.parked_records(claim).map_err(Fail::other)?;
                bots.register_owned(claim, &records, Ownership::Sealed)
                    .map_err(Fail::other)?;
            } else if fenced.len() != claim.bots.len() {
                return fail("Incomplete sealed registry.");
            }
        }
        _ => return fail("Incomplete source bot registry."),
    }
    restore_room()?;
    let decision = Ledger::decide(profile(bots)?, claim, Ownership::Restored);
    bots.refresh_ownership();
    decision.map_err(ledger_error)
}

pub(super) fn publish(
    bots: &mut Bots,
    claim: &Claim,
    records: &[BotRecord],
    applied: bool,
    staged: &RoomTransfer,
    mut latest: impl FnMut(&str) -> u64,
) -> R<()> {
    if staged.source().id != claim.room || !applied {
        return fail("Wait for the destination group receipt before starting the bots.");
    }
    let receipt = momo_base::sha256_hex(
        &serde_json::to_vec(claim).map_err(|_| Fail::other("Invalid bot transfer."))?,
    );
    let ledger = Ledger::load(profile(bots)?).map_err(ledger_error)?;
    // Only an explicit pending marker permits a fresh install after Active.
    // A legacy batch with no remaining rows may have been deleted.
    if ledger
        .get(&claim.operation)
        .is_some_and(|e| e.phase == Ownership::Active && e.registered != Some(false))
        || bots.all().iter().any(|bot| claim.bots.contains(&bot.id))
        || !bots.fenced_records(claim).is_empty()
    {
        bots.confirm_registration(claim, records, &receipt)
            .map_err(Fail::other)?;
    } else {
        install_registration(bots, claim, records, &receipt, &mut latest)?;
    }
    // A failed directory sync can still leave the new ledger visible.
    let decision = Ledger::registered(profile(bots)?, claim);
    bots.refresh_ownership();
    decision.map_err(ledger_error)
}

fn install_registration(
    bots: &mut Bots,
    claim: &Claim,
    records: &[BotRecord],
    receipt: &str,
    latest: &mut impl FnMut(&str) -> u64,
) -> R<()> {
    for bot in records {
        let folder = Path::new(&bot.folder);
        let identity = crate::fs::disk::directory_identity(folder)
            .map_err(|_| Fail::other("Cannot verify the installed bot folder."))?;
        if bot
            .folder_identity
            .as_ref()
            .is_some_and(|expected| *expected != identity)
        {
            return fail("The installed bot folder changed.");
        }
    }
    Ledger::decide(profile(bots)?, claim, Ownership::Active).map_err(ledger_error)?;
    let mut incoming = records.to_vec();
    for bot in &mut incoming {
        bot.ownership_receipt = Some(receipt.to_owned());
        bot.items_seen = latest(&bot.id);
    }
    bots.register_owned(claim, &incoming, Ownership::Active)
        .map_err(Fail::other)
}

/// A private part of the destination receipt. This survives a crash between
/// publishing the room and atomically registering its new local bots.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Pending {
    pub claim: Claim,
    pub records: Vec<BotRecord>,
}

impl Pending {
    fn check(&self, peer: &str, token: &str, digest: &str, staged: &RoomTransfer) -> R<()> {
        let claim = &self.claim;
        if claim.peer != peer
            || claim.operation != token
            || claim.digest != digest
            || claim.room != staged.source().id
            || self.records.len() != claim.bots.len()
            || self
                .records
                .iter()
                .map(|bot| &bot.id)
                .collect::<BTreeSet<_>>()
                != claim.bots.iter().collect()
            || !claim
                .bots
                .iter()
                .all(|id| staged.source().members.contains(id))
        {
            return fail("The bot reservation does not match this transfer.");
        }
        Ok(())
    }

    pub(super) fn reserve(
        &self,
        bots: &Bots,
        peer: &str,
        token: &str,
        digest: &str,
        staged: &RoomTransfer,
    ) -> R<()> {
        self.check(peer, token, digest, staged)?;
        if self.records.iter().any(|bot| {
            bots.find(&bot.id).is_some()
                || bots.find(&bot.name).is_some()
                || super::super::bot_folders::claimed(bots, &bot.folder, None)
        }) {
            return fail("A reserved destination bot or folder is already in use.");
        }
        Ledger::decide(profile(bots)?, &self.claim, Ownership::Reserved).map_err(ledger_error)
    }

    pub(super) fn cancel(
        &self,
        bots: &Bots,
        peer: &str,
        token: &str,
        digest: &str,
        staged: &RoomTransfer,
    ) -> R<()> {
        self.check(peer, token, digest, staged)?;
        if bots
            .all()
            .iter()
            .any(|bot| self.claim.bots.contains(&bot.id))
        {
            return fail("A reserved bot is already registered.");
        }
        let profile = profile(bots)?;
        if Ledger::load(profile)
            .map_err(ledger_error)?
            .get(token)
            .is_some()
        {
            Ledger::decide(profile, &self.claim, Ownership::Cancelled).map_err(ledger_error)?;
        }
        Ok(())
    }
}

impl AgentControl {
    // Called under bot_moves, the same write lock held for installation,
    // sealing and registration. Neither side's unregistered folders are orphans.
    pub(in crate::agentctl::service::work) fn transfer_folders(
        &self,
        bots: &Bots,
    ) -> R<Vec<String>> {
        let Some(root) = bots.profile() else {
            return Ok(Vec::new());
        };
        let ledger = Ledger::load(root).map_err(ledger_error)?;
        let mut paths = Vec::new();
        for entry in ledger.entries() {
            let claim = &entry.claim;
            let records = match entry.phase {
                Ownership::Restored => {
                    // Older writers released the seal before replacing bots.json.
                    if entry.registered == Some(true)
                        || bots.all().iter().any(|b| claim.bots.contains(&b.id))
                    {
                        continue;
                    }
                    let outgoing = self.transfers.store.load::<Attempt>(OUTGOING)?;
                    if !outgoing
                        .is_some_and(|a| a.phase == Phase::Pending && a.ownership() == *claim)
                    {
                        continue;
                    }
                    bots.parked_records(claim).map_err(Fail::other)?
                }
                Ownership::Sealed => bots.parked_records(claim).map_err(Fail::other)?,
                Ownership::Active if entry.registered == Some(true) => continue,
                Ownership::Active
                    if claim
                        .bots
                        .iter()
                        .all(|id| bots.find(id).is_some_and(|b| b.id == *id)) =>
                {
                    continue;
                }
                Ownership::Reserved | Ownership::Active => {
                    let pending: Pending = self
                        .transfers
                        .store
                        .load(&format!("reserved-{}", claim.operation))?
                        .filter(|p: &Pending| {
                            p.claim == *claim
                                && p.records.iter().map(|b| &b.id).collect::<BTreeSet<_>>()
                                    == claim.bots.iter().collect()
                        })
                        .ok_or_else(|| Fail::other("Cannot verify reserved bot folders."))?;
                    pending.records
                }
                Ownership::Cancelled => continue,
            };
            paths.extend(records.into_iter().map(|b| b.folder));
        }
        Ok(paths)
    }

    pub(super) fn prepare_registration(
        &self,
        plan: &Plan,
        claim: Claim,
        registrations: &Registrations,
    ) -> R<Pending> {
        let shown = crate::routines::sidebar_projects::listed();
        let root = self
            .bots_root
            .as_deref()
            .ok_or_else(|| Fail::other("No destination bots folder."))?;
        let mut records = Vec::new();
        let mut folders = BTreeSet::new();
        for (id, entry) in registrations {
            let folder = {
                let bots = self.bots();
                if bots.find(id).is_some() || bots.find(&entry.name).is_some() {
                    return fail("A destination bot already uses the selected name or ID.");
                }
                super::super::bot_folders::available(root, &bots, &entry.name, None)?
            };
            let mut bot = incoming(id, entry, plan, &claim.peer, &folder, &shown)?;
            if !folders.insert(crate::paths::nfc(&bot.folder).to_lowercase())
                || super::super::bot_folders::claimed(&self.bots(), &bot.folder, None)
            {
                return fail("Choose distinct unclaimed destination bot folders.");
            }
            let cwd = Path::new(&bot.folder);
            room_transfer_files::install_identity(cwd, &entry.files, false)?;
            let model = room_model::runs_on(&bot, None)
                .ok_or_else(|| Fail::other("Missing destination model."))?;
            if !self.transfer_model_available(&model) {
                return fail("The destination account or model changed.");
            }
            // incoming requires an explicit source scope, including the resolved
            // all-servers case. An empty intersection must never mean unrestricted.
            bot.host_mcp = Some(
                self.transfer_servers(cwd, bot.host_mcp.take())
                    .into_iter()
                    .collect(),
            );
            records.push(bot);
        }
        Ok(Pending { claim, records })
    }

    pub(super) fn finish_registration(
        &self,
        receipt: &Receipt,
        peer: &str,
        token: &str,
        staged: &RoomTransfer,
    ) -> R<()> {
        let Some(pending) = &receipt.registry else {
            return Ok(());
        };
        pending.check(peer, token, &receipt.digest, staged)?;
        let _guard = self.bot_moves.try_write().map_err(|_| busy())?;
        let mut bots = self.bots();
        let applied = publication_applied(&self.rooms(), staged)?;
        publish(
            &mut bots,
            &pending.claim,
            &pending.records,
            applied,
            staged,
            |id| self.items().latest_event(id),
        )
    }
}

#[cfg(test)]
mod tests;
