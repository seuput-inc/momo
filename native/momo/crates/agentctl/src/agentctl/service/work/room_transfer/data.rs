//! Only ids cross the link as selectors. Each host resolves them in its own registry.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::super::room_transfer_files;
use super::*;
use crate::agentctl::journal::items::transfer::{
    Archive, Snapshot as History, Transcripts, moved, owner_history,
};
use crate::agentctl::journal::rooms::RoomFile;
use crate::agentctl::journal::{
    items::transfer::ownership as boards,
    ownership::{Bundle, VERSION},
};
use crate::relock::Relock;
use crate::sessions::ownership as chats;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    room: RoomRecord,
    plan: Plan,
    roster: String,
    files: room_transfer_files::Bundle,
    history: Option<History>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ownership: Option<crate::agentctl::journal::ownership::Bundle>,
}

// Only the board and memory copies follow the handoff. Never rewrite the
// historical identities or the membership plan with this projection.
fn changes(plan: &Plan, room: &RoomRecord) -> R<BTreeMap<String, String>> {
    let room = plan.current(room);
    plan.check(&room.members)?;
    let mut effective = plan.mapping.clone();
    effective.extend(plan.roles.clone());
    moved(&room, &effective).map_err(board_error)
}

fn valid_home(row: &chats::ChatSummary) -> bool {
    matches!(
        (&row.home, row.home_reason),
        (Some(_), None) | (None, Some(chats::HomeReason::NotSet))
    )
}

fn decode_snapshot(bytes: &[u8]) -> R<Snapshot> {
    let snapshot: Snapshot = serde_json::from_slice(bytes)
        .map_err(|_| Fail::other("Cannot read the staged group snapshot."))?;
    match &snapshot.ownership {
        None if snapshot.plan.move_bots.is_empty() => (),
        Some(bundle)
            if bundle.version == crate::agentctl::journal::ownership::VERSION
                && !bundle.bots.is_empty()
                && bundle.bots.keys().eq(snapshot.plan.move_bots.iter())
                && snapshot.history.is_none()
                && !bundle.boards.is_null()
                && crate::sessions::ownership::summary(&bundle.chats).is_ok_and(|map| {
                    map.keys().eq(bundle.bots.keys()) && map.values().all(valid_home)
                }) => {}
        _ => return fail("Incomplete or mismatched bot ownership snapshot."),
    }
    Ok(snapshot)
}

pub(super) fn board_error(error: std::io::Error) -> Fail {
    let reason = crate::agentctl::journal::ownership::HistoryIssue::reason(&error);
    Fail::other(format!("Could not verify the bot history. {reason}."))
}

impl AgentControl {
    fn ownership_profile(&self) -> R<PathBuf> {
        self.bots()
            .profile()
            .map(Path::to_path_buf)
            .ok_or_else(|| Fail::other("Missing local bot profile."))
    }

    pub(super) fn rollback_owned(&self, pending: &registration::Pending) -> R<()> {
        let profile = self.ownership_profile()?;
        let claim = &pending.claim;
        if crate::agentctl::journal::ownership::Ledger::load(&profile)
            .map_err(board_error)?
            .get(&claim.operation)
            .is_some()
        {
            boards::rollback(&profile, &mut self.items(), claim).map_err(board_error)?;
            chats::rollback(&profile, claim).map_err(board_error)?;
        }
        Ok(())
    }

    fn install_owned(
        &self,
        pending: &mut registration::Pending,
        bundle: &Bundle,
        room: &RoomRecord,
    ) -> R<()> {
        let profile = self.ownership_profile()?;
        let claim = &pending.claim;
        let mut records = pending.records.clone();
        for bot in &mut records {
            let folder = Path::new(&bot.folder);
            if bot.managed_folder == Some(true) {
                crate::disk::tree::make_dirs(folder, 0o700)
                    .map_err(|_| Fail::other("Could not create the destination bot folder."))?;
            }
            bot.folder_identity = Some(
                crate::fs::disk::directory_identity(folder)
                    .map_err(|_| Fail::other("Cannot identify the installed bot folder."))?,
            );
            room_transfer_files::install_identity(folder, &bundle.bots[&bot.id].files, true)?;
            bot.superseded_sessions.clear();
        }
        let paths =
            chats::install(&profile, claim, &mut records, &bundle.chats).map_err(board_error)?;
        for bot in &mut records {
            if let Some(thread) = room.threads.get(&bot.id) {
                let mapped = paths
                    .get(thread)
                    .filter(|p| bot.is_room_chat(p))
                    .ok_or_else(|| Fail::other("Missing transferred group conversation."))?;
                bot.superseded_sessions
                    .insert(thread.clone(), mapped.clone());
            }
        }
        boards::install_linked(
            &profile,
            &mut self.items(),
            claim,
            &bundle.boards,
            Some(&paths),
        )
        .map_err(board_error)?;
        pending.records = records;
        Ok(())
    }

    pub(super) async fn capture(&self, ctx: &IpcContext, plan: &Plan) -> R<Vec<u8>> {
        self.capture_inner(ctx, plan, &[]).await
    }

    pub(super) async fn review_digest(
        &self,
        ctx: &IpcContext,
        plan: &Plan,
        workers: &[workers::Worker],
    ) -> R<String> {
        Ok(momo_base::sha256_hex(
            &self.capture_inner(ctx, plan, workers).await?,
        ))
    }

    async fn capture_inner(
        &self,
        ctx: &IpcContext,
        plan: &Plan,
        workers: &[workers::Worker],
    ) -> R<Vec<u8>> {
        if !plan.move_bots.is_empty() {
            self.reconcile_worker_exits(Some(&plan.move_bots)).await;
            self.reconcile_remote_workers(None, Some(&plan.move_bots));
        }
        let registrations = if plan.move_bots.is_empty() {
            None
        } else {
            Some(
                self.registrations(plan)
                    .await?
                    .map_err(|issues| Fail::other(issues.join("\n")))?,
            )
        };
        let lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        let roster = self.transfer_roster(plan, None)?;
        let selected = changes(plan, &self.transfer_source(plan)?)?;
        let ids = selected.keys().cloned().collect::<BTreeSet<_>>();
        let control = self.clone();
        let plan = plan.clone();
        let state = self.host.state();
        #[cfg(test)]
        let mut state = (*state).clone();
        #[cfg(test)]
        if state.prefs_file.is_none() {
            state.prefs_file = ctx
                .user_data
                .as_ref()
                .map(|p| p.join("prefs.json").display().to_string());
        }
        let transcripts = if ids.is_empty() {
            None
        } else {
            let bots = self.bots().all().to_vec();
            Some(
                Transcripts::load(ctx, &state, &bots, &ids)
                    .await
                    .map_err(board_error)?,
            )
        };
        let ownership = if let Some(bots) = registrations {
            let mut moving = self
                .bots()
                .all()
                .iter()
                .filter(|b| plan.move_bots.contains(&b.id))
                .cloned()
                .collect::<Vec<_>>();
            let issues =
                conversations::include_open(&mut moving, &state, &self.transfer_source(&plan)?);
            if !issues.is_empty() {
                return fail(issues.join("\n"));
            }
            let chats = chats::capture(ctx, &state, &moving)
                .await
                .map_err(board_error)?;
            if !chats::summary(&chats)
                .map_err(board_error)?
                .values()
                .all(valid_home)
            {
                return fail("Verify every moving bot's Home before continuing.");
            }
            let profile = self.ownership_profile()?;
            let boards = {
                let items = self.items();
                let captured = if workers.is_empty() {
                    boards::capture_for_move(&profile, &items, &plan.move_bots)
                } else {
                    let pausing = workers.iter().map(|w| w.item.as_str()).collect();
                    boards::pause_fingerprint(&profile, &items, &plan.move_bots, &pausing)
                };
                captured.map_err(|error| {
                    // Resolve labels only against source records, never against a peer payload.
                    if let Some(work) = error.get_ref().and_then(|e| {
                        e.downcast_ref::<crate::agentctl::journal::items::transfer::HeldWorker>()
                    }) && let Some(bot) = moving.iter().find(|bot| bot.id == work.bot)
                    {
                        let device = match work.device.as_deref() {
                            None => "this computer".to_owned(),
                            Some(id) => state
                                .device(id)
                                .filter(|d| !d.name.is_empty() && d.name != id)
                                .map_or_else(|| id.to_owned(), |d| format!("{} ({id})", d.name)),
                        };
                        let reason = if work.reserved {
                            "worker reservation is still pending"
                        } else if work
                            .device
                            .as_deref()
                            .is_some_and(|id| !state.summaries_known(Some(id)))
                        {
                            "cannot confirm remote worker termination"
                        } else if work.revoked {
                            "worker termination has not been confirmed"
                        } else {
                            "worker is still holding the assignment"
                        };
                        return Fail::other(format!(
                            "{} · Item #{} generation {} on {device} · {reason}.",
                            bot.name, work.number, work.generation
                        ));
                    }
                    let issues = boards::attachment_blockers(&profile, &items, &moving);
                    if issues.is_empty() {
                        board_error(error)
                    } else {
                        Fail::other(issues.join("\n"))
                    }
                })?
            };
            Some(Bundle {
                version: VERSION,
                bots,
                boards,
                chats,
            })
        } else {
            None
        };
        drop(lifecycle);
        tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.try_write().map_err(|_| busy())?;
            let room = control.transfer_source(&plan)?;
            if control.transfer_roster(&plan, None)? != roster {
                return fail("Group membership or permissions changed while reading the history.");
            }
            control.check_room_threads(&room)?;
            let root = control.file_root()?;
            control.check_transfer_work(&plan, false)?;
            let mut selected = selected;
            selected.extend(plan.move_bots.iter().map(|id| (id.clone(), id.clone())));
            let folders = control.move_folders(selected, false)?;
            let _memory = control.memory_queue.relock();
            let files =
                room_transfer_files::export(&room.id, &root, &attachments(&room), &folders)?;
            let history = if let Some(chats) = transcripts {
                let bots = control.bots();
                let items = control.items();
                let latest = control.host.state();
                #[cfg(test)]
                let mut latest = (*latest).clone();
                #[cfg(test)]
                {
                    latest.prefs_file.clone_from(&state.prefs_file);
                }
                Some(
                    chats
                        .capture(&items, bots.all(), &latest)
                        .map_err(board_error)?,
                )
            } else {
                None
            };
            let bytes = serde_json::to_vec(&Snapshot {
                files,
                room,
                plan,
                roster,
                history,
                ownership,
            })
            .map_err(|_| Fail::other("Cannot serialize this group."))?;
            if bytes.len() > link::MAX_BYTES {
                return fail("This snapshot is too large to transfer safely.");
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| Fail::other("Group snapshot interrupted."))?
    }

    // Each computer can validate only its own session aliases and tombstones.
    // Reused members keep their existing chats. A new bot must start its own.
    fn check_room_threads(&self, room: &RoomRecord) -> R<()> {
        let bots = self.bots().all().to_vec();
        for bot in bots.iter().filter(|b| room.members.contains(&b.id)) {
            if let Some(path) = room.threads.get(&bot.id)
                && self.kept_room_chat(bot, path).is_none()
            {
                return fail("A group chat is missing, deleted or no longer belongs to this bot.");
            }
        }
        Ok(())
    }

    fn file_root(&self) -> R<PathBuf> {
        self.rooms()
            .files()
            .ok_or_else(|| Fail::other("No saved group folder."))
    }

    // A source item can still wake its original bot after the group is parked.
    // The destination keeps its own board and approval authority throughout.
    pub(super) fn check_transfer_work(&self, plan: &Plan, target: bool) -> R<()> {
        let ids: BTreeSet<_> = plan
            .mapping
            .iter()
            .filter(|(old, new)| old != new)
            .chain(&plan.roles)
            .map(|(old, new)| if target { new } else { old })
            .collect();
        let items = self.items();
        for item in items.all_open().filter(|item| ids.contains(&item.bot)) {
            if !target {
                return fail(
                    "Finish open work on the source computer before transferring bot history.",
                );
            }
            // An outstanding question can create a leader turn in review_questions.
            if item.status == "needs_you" || item.question.is_some() {
                return fail(
                    "Resolve pending questions on the destination computer before moving the group.",
                );
            }
            if !matches!(item.status.as_str(), "planned" | "waiting")
                || item.work.as_ref().is_some_and(|work| !work.released)
            {
                return fail("Wait for active work on the destination computer to finish.");
            }
        }
        Ok(())
    }

    fn move_folders(
        &self,
        changes: BTreeMap<String, String>,
        target: bool,
    ) -> R<BTreeMap<String, PathBuf>> {
        let mut folders = BTreeMap::new();
        for (old, new) in changes {
            let id = if target { &new } else { &old };
            let bot = self.bot_by_id(id)?;
            if bot.moving.is_some()
                || bot.sessions.iter().any(|session| {
                    self.chat_tab(session)
                        .is_some_and(|tab| tab.busy || super::super::room_runs::goes_on(&tab))
                })
            {
                return fail("Wait for all mapped bot chats and folder moves to finish.");
            }
            folders.insert(old, PathBuf::from(bot.folder));
        }
        Ok(folders)
    }

    pub(super) fn verify(
        &self,
        peer: &str,
        bytes: &[u8],
        expected: &str,
        pending: Option<&registration::Pending>,
    ) -> R<RoomTransfer> {
        let snapshot = decode_snapshot(bytes)?;
        let plan = &snapshot.plan;
        self.check_transfer_members(plan, &snapshot.room.members, &[])?;
        if snapshot.room.id != plan.id
            || snapshot.room.open_turns(None).next().is_some()
            || self.destination(peer, plan, &snapshot.room.name)?.0 != expected
        {
            return fail("The destination changed. Preview the transfer again.");
        }
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        if let Some(bundle) = &snapshot.ownership {
            let profile = self.ownership_profile()?;
            chats::check(&profile, &plan.move_bots, &bundle.chats).map_err(board_error)?;
            boards::check(&self.items(), &plan.move_bots, &bundle.boards).map_err(board_error)?;
        } else {
            self.transfer_files(&snapshot, false, pending)?;
        }
        let (room, mapping) = plan.active(&snapshot.room);
        self.check_room_threads(&room)?;
        let rooms = self
            .rooms()
            .plan_transfer(&room, &mapping, &plan.leader)
            .map_err(Fail::other)?;
        if rooms.conflicts().len() != plan.release.len()
            || rooms
                .conflicts()
                .iter()
                .any(|room| !plan.release.contains(&room.id))
        {
            return fail("The groups releasing members changed.");
        }
        Ok(rooms)
    }

    pub(super) fn stage_records(
        &self,
        directory: &Path,
        peer: &str,
        token: &str,
        bytes: &[u8],
    ) -> R<(Option<Binding>, Option<registration::Pending>)> {
        let snapshot = decode_snapshot(bytes)?;
        if let Some(bundle) = &snapshot.ownership {
            let claim =
                registration::claim(&snapshot.plan, peer, token, &momo_base::sha256_hex(bytes));
            let pending = self.prepare_registration(&snapshot.plan, claim, &bundle.bots)?;
            self.transfer_files(&snapshot, false, Some(&pending))?;
            // Flush a private reservation before acknowledging staging.
            self.transfers
                .store
                .save(&format!("reserved-{}", pending.claim.operation), &pending)?;
            return Ok((None, Some(pending)));
        }
        let changes = changes(&snapshot.plan, &snapshot.room)?;
        let Some(history) = snapshot.history else {
            if changes.is_empty() {
                return Ok((None, None));
            }
            return fail("Missing bot history.");
        };
        let bots = self.bots();
        let mut items = self.items();
        let binding =
            Binding::checked(token, &items, bots.all(), &history, &changes).map_err(board_error)?;
        Archive::stage(directory, &mut items, bots.all(), &binding, history)
            .map_err(board_error)?;
        Ok((Some(binding), None))
    }

    fn transfer_files(
        &self,
        snapshot: &Snapshot,
        commit: bool,
        pending: Option<&registration::Pending>,
    ) -> R<()> {
        let root = self.file_root()?;
        let mut folders = self.move_folders(changes(&snapshot.plan, &snapshot.room)?, true)?;
        if let Some(pending) = pending {
            for bot in &pending.records {
                folders.insert(bot.id.clone(), PathBuf::from(&bot.folder));
            }
        }
        // New managed folders must not appear until the source is sealed.
        // Verify every byte using empty destinations for these absent roots.
        let scratch = if !commit && pending.is_some() {
            Some(
                tempfile::tempdir_in(self.ownership_profile()?)
                    .map_err(|_| Fail::other("Cannot verify incoming files."))?,
            )
        } else {
            None
        };
        if let Some(scratch) = scratch {
            for (index, path) in folders.values_mut().enumerate() {
                if !path
                    .try_exists()
                    .map_err(|_| Fail::other("Cannot inspect destination."))?
                {
                    *path = scratch.path().join(index.to_string());
                    std::fs::create_dir(&*path)
                        .map_err(|_| Fail::other("Cannot verify incoming files."))?;
                }
            }
            return room_transfer_files::apply(
                &snapshot.room.id,
                &root,
                &attachments(&snapshot.room),
                &folders,
                &snapshot.files,
                false,
            );
        }
        let _memory = self.memory_queue.relock();
        room_transfer_files::apply(
            &snapshot.room.id,
            &root,
            &attachments(&snapshot.room),
            &folders,
            &snapshot.files,
            commit,
        )
    }

    pub(super) async fn pause_owned_schedules(&self, attempt: &Attempt, bytes: &[u8]) -> R<()> {
        if attempt.plan.move_bots.is_empty() {
            return Ok(());
        }
        let snapshot = source_snapshot(attempt, bytes)?;
        let bundle = snapshot
            .ownership
            .ok_or_else(|| Fail::other("Incomplete bot transfer."))?;
        let ids = bundle
            .bots
            .values()
            .flat_map(|bot| bot.schedules.iter().map(|s| s.id.clone()))
            .collect::<BTreeSet<_>>();
        if ids.is_empty() {
            return Ok(());
        }
        let source = self
            .schedule_source(None)
            .ok_or_else(|| Fail::other("Open the local schedules first."))?;
        let state = source.state().await?;
        for id in &ids {
            let row = state
                .schedules
                .iter()
                .find(|s| s.id == *id)
                .ok_or_else(|| Fail::other("Schedules changed during transfer."))?;
            if row.draft.enabled && source.set_enabled(id, false).await?.enabled {
                return fail("Could not pause a schedule.");
            }
        }
        let state = source.state().await?;
        if state
            .schedules
            .iter()
            .any(|s| ids.contains(&s.id) && s.draft.enabled)
            || state
                .runs
                .iter()
                .any(|r| ids.contains(&r.schedule_id) && r.status == "running")
        {
            return fail("Wait for the moving bots' schedules to stop.");
        }
        Ok(())
    }

    pub(super) fn fence(&self, attempt: &Attempt, bytes: &[u8]) -> R<()> {
        let snapshot = source_snapshot(attempt, bytes)?;
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        self.check_transfer_work(&attempt.plan, false)?;
        if let Some(bundle) = snapshot.ownership {
            let profile = self.ownership_profile()?;
            let mut bots = self.bots();
            let items = self.items();
            if bots
                .all()
                .iter()
                .any(|b| attempt.plan.move_bots.contains(&b.id))
                && boards::capture_for_move(&profile, &items, &attempt.plan.move_bots)
                    .map_err(board_error)?
                    != bundle.boards
            {
                return fail("The source board changed. Cancel and preview the transfer again.");
            }
            self.rooms()
                .park_for(&snapshot.room, Some(&attempt.plan.target))
                .map_err(Fail::other)?;
            #[cfg(test)]
            self.transfers.checkpoint("parked")?;
            registration::seal(&mut bots, &attempt.ownership())?;
        } else {
            self.rooms()
                .park_for(&snapshot.room, Some(&attempt.plan.target))
                .map_err(Fail::other)?;
        }
        Ok(())
    }

    pub(super) fn confirm_parked(&self, attempt: &Attempt, bytes: &[u8]) -> R<bool> {
        let snapshot = source_snapshot(attempt, bytes)?;
        // The destination may still have an old paired feed after reconnect.
        // Recheck local grants and pauses before attesting to a pending activation.
        let plan = &attempt.plan;
        if !plan.move_bots.is_empty() && !registration::sealed(&self.bots(), &attempt.ownership())?
        {
            return fail("Cannot verify the source bot seal.");
        }
        let local = self.bots().all().to_vec();
        let moved = changes(plan, &snapshot.room)?;
        for id in plan.mapping.keys() {
            if let Some(bot) = local.iter().find(|bot| bot.id == *id) {
                if bot.paused != plan.paused.contains(id)
                    || !super::super::rooms_shared::takes_from(bot, &plan.target)
                {
                    return fail("A source member's pause or sharing settings changed.");
                }
            } else if moved.contains_key(id) {
                return fail("A transferred source bot is missing.");
            }
        }
        let mut rooms = self.rooms();
        if rooms.all().iter().any(|r| {
            r.members
                .iter()
                .any(|id| plan.mapping.values().any(|member| member == id))
        }) {
            return fail("A group member joined another source group.");
        }
        if rooms.all().iter().any(|room| room.id == attempt.plan.id) {
            return Ok(false);
        }
        // With no live row and the journal still locked, park_source can
        // only confirm the exact durable parked copy. Missing rows fail.
        rooms.park_source(&snapshot.room).map_err(Fail::other)?;
        Ok(true)
    }

    pub(super) fn restore(&self, attempt: &Attempt, bytes: &[u8]) -> R<()> {
        let snapshot = source_snapshot(attempt, bytes)?;
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        let mut restoring = (!attempt.plan.move_bots.is_empty()).then(|| self.bots());
        let mut rooms = self.rooms();
        if let Some(bots) = restoring.as_mut() {
            return registration::restore(bots, &attempt.ownership(), || {
                self.restore_room(&mut rooms, &snapshot)
            });
        }
        self.restore_room(&mut rooms, &snapshot)
    }

    fn restore_room(&self, rooms: &mut Rooms, snapshot: &Snapshot) -> R<()> {
        let files = attachments(&snapshot.room);
        if !rooms.all().iter().any(|room| room.id == snapshot.room.id) {
            // Recheck the parked record under the same lock before restoring
            // files. A missing seal cannot be reconstructed from the snapshot.
            rooms.park_source(&snapshot.room).map_err(Fail::other)?;
            if !files.is_empty() {
                let root = rooms
                    .files()
                    .ok_or_else(|| Fail::other("No saved group folder."))?;
                // The bundle authenticates attachments and memory together.
                // Discard the memory output in private temporary folders so
                // restoring swept attachments never touches live bot files.
                let directory = self.transfers.store.directory(OUTGOING)?;
                let scratch = tempfile::tempdir_in(directory)
                    .map_err(|_| Fail::other("Could not prepare recovery."))?;
                let mut folders = BTreeMap::new();
                for (index, bot) in changes(&snapshot.plan, &snapshot.room)?
                    .into_keys()
                    .chain(snapshot.plan.move_bots.iter().cloned())
                    .enumerate()
                {
                    let dir = scratch.path().join(index.to_string());
                    std::fs::create_dir(&dir)
                        .map_err(|_| Fail::other("Could not prepare recovery."))?;
                    folders.insert(bot, dir);
                }
                room_transfer_files::apply(
                    &snapshot.room.id,
                    &root,
                    &files,
                    &folders,
                    &snapshot.files,
                    true,
                )?;
            }
        }
        rooms.restore_source(&snapshot.room).map_err(Fail::other)
    }

    pub(super) fn install(
        &self,
        peer: &str,
        key: &str,
        token: &str,
        bytes: &[u8],
        receipt: &mut Receipt,
    ) -> R<()> {
        let snapshot = decode_snapshot(bytes)?;
        if snapshot.ownership.is_some() != receipt.registry.is_some() {
            return fail("Incomplete ownership receipt.");
        }
        let directory = self.transfers.store.directory(key)?;
        let rooms = RoomTransfer::staged(&directory).map_err(Fail::other)?;
        let (active, mapping) = snapshot.plan.active(&snapshot.room);
        if rooms.source() != &active {
            return fail("The staged group no longer matches the source.");
        }
        let changes = changes(&snapshot.plan, &snapshot.room)?;
        match (&receipt.binding, &snapshot.history) {
            (Some(binding), Some(history)) => {
                // Recheck the saved operation, both owners, exact bot IDs and board digest.
                let bots = self.bots().all().to_vec();
                let items = self.items();
                let current = Binding::checked(token, &items, &bots, history, &changes)
                    .map_err(board_error)?;
                if &current != binding {
                    return fail("The staged board no longer matches the source.");
                }
                Archive::recover(&directory, &items, binding).map_err(board_error)?;
            }
            (None, None) if changes.is_empty() => {}
            _ => return fail("Missing staged board history."),
        }
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        self.check_room_threads(rooms.source())?;
        if self
            .destination(peer, &snapshot.plan, &snapshot.room.name)?
            .0
            != receipt.expected
        {
            return fail("The transfer plan is stale.");
        }
        #[cfg(all(test, unix))]
        self.before_transfer_write("files");
        if let (Some(bundle), Some(pending)) = (&snapshot.ownership, &mut receipt.registry) {
            self.install_owned(pending, bundle, &snapshot.room)?;
        }
        self.transfer_files(&snapshot, true, receipt.registry.as_ref())?;
        // File installation can take time. Recheck every displaced room under
        // the same lock that publishes membership and its journal receipt.
        let mut journal = self.rooms();
        if journal
            .plan_transfer(&active, &mapping, &snapshot.plan.leader)
            .map_err(Fail::other)?
            != rooms
        {
            return fail("The destination group changed during installation.");
        }
        let origin = Origin {
            source: peer.into(),
            key: key.into(),
            mapping: changes,
        };
        #[cfg(all(test, unix))]
        self.before_transfer_write("origin");
        self.transfers
            .store
            .save(&origin_key(&snapshot.room), &origin)?;
        receipt.phase = Decision::Publishing;
        #[cfg(all(test, unix))]
        self.before_transfer_write("publishing");
        let result = self.transfers.store.save(key, receipt).and_then(|()| {
            journal
                .apply_transfer(&rooms, &snapshot.plan.release)
                .map_err(Fail::other)
        });
        // Only the failing writer can rule out publication. After a crash an
        // older writer could have dropped both the group and the receipt.
        if result.is_err() && !publication_applied(&journal, &rooms)? {
            receipt.phase = Decision::Installing;
            self.transfers.store.save(key, receipt)?;
        }
        result
    }

    fn origin(&self, id: &str) -> R<Option<Origin>> {
        let key = self
            .rooms()
            .all()
            .iter()
            .find(|r| r.id == id)
            .map(origin_key);
        match key {
            Some(key) => self.transfers.store.load(&key),
            None => Ok(None),
        }
    }

    pub(super) fn transfer_archive(&self, id: &str) -> R<Value> {
        let mut state = self.bots_state();
        let Some(origin) = self.origin(id)? else {
            return Ok(state);
        };
        let store = &self.transfers.store;
        let receipt: Receipt = store
            .load(&origin.key)?
            .ok_or_else(|| Fail::other("Missing group receipt."))?;
        if let (Decision::Moved, Some(binding)) = (receipt.phase, receipt.binding) {
            let directory = store.directory(&origin.key)?;
            let staged = RoomTransfer::staged(&directory).map_err(Fail::other)?;
            if staged.source().id != id
                || !self
                    .rooms()
                    .transfer_applied(&staged)
                    .map_err(Fail::other)?
            {
                return fail("Missing group publication receipt.");
            }
            let archive =
                Archive::recover(&directory, &self.items(), &binding).map_err(board_error)?;
            let mut history = owner_history(&archive).map_err(board_error)?;
            history["source"] = json!(origin.source);
            history["mapping"] = json!(origin.mapping);
            state["roomArchive"] = history;
        }
        Ok(state)
    }

    pub(in crate::agentctl::service::work) fn room_moved_from(
        &self,
        room: &str,
        device: &str,
    ) -> bool {
        self.origin(room)
            .ok()
            .flatten()
            .is_some_and(|origin| origin.source == device)
    }
}

fn source_snapshot(attempt: &Attempt, bytes: &[u8]) -> R<Snapshot> {
    let snapshot = decode_snapshot(bytes)?;
    if snapshot.plan != attempt.plan || snapshot.room.id != attempt.plan.id {
        return fail("The source snapshot no longer matches the approved plan.");
    }
    Ok(snapshot)
}

fn attachments(room: &RoomRecord) -> Vec<RoomFile> {
    room.messages
        .iter()
        .flat_map(|post| post.room_files().cloned())
        .collect()
}

#[derive(Serialize, Deserialize)]
struct Origin {
    source: String,
    key: String,
    mapping: BTreeMap<String, String>,
}

// Scope offline queuing and archive reads to this room incarnation.
fn origin_key(room: &RoomRecord) -> String {
    let digest = momo_base::sha256_hex(json!([room.id, room.created_at]).to_string().as_bytes());
    format!("origin-{digest}.json")
}
