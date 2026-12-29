//! Only ids cross the link as selectors. Each host resolves them in its own registry.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::super::room_transfer_files;
use super::*;
use crate::agentctl::journal::items::transfer::{
    Archive, Snapshot as History, Transcripts, moved, owner_history,
};
use crate::agentctl::journal::rooms::RoomFile;
use crate::relock::Relock;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    room: RoomRecord,
    plan: Plan,
    roster: String,
    files: room_transfer_files::Bundle,
    history: Option<History>,
}

fn decode_snapshot(bytes: &[u8]) -> R<Snapshot> {
    serde_json::from_slice(bytes).map_err(|_| Fail::other("Cannot read the staged group snapshot."))
}

fn board_error(_: std::io::Error) -> Fail {
    Fail::other(
        "Could not verify the bot history. Check for active workers or hidden, deleted or unavailable conversations.",
    )
}

impl AgentControl {
    pub(super) async fn capture(&self, ctx: &IpcContext, plan: &Plan) -> R<Vec<u8>> {
        let ids = plan.changes().into_keys().collect::<BTreeSet<_>>();
        let control = self.clone();
        let plan = plan.clone();
        let lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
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
        drop(lifecycle);
        tokio::task::spawn_blocking(move || {
            let _lifecycle = control.bot_moves.try_write().map_err(|_| busy())?;
            let room = control.transfer_source(&plan)?;
            let roster = control.transfer_roster(&plan, None)?;
            control.check_room_threads(&room)?;
            let root = control.file_root()?;
            let folders = control.move_folders(&plan, false)?;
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

    fn move_folders(&self, plan: &Plan, target: bool) -> R<BTreeMap<String, PathBuf>> {
        let mut folders = BTreeMap::new();
        let changes = plan.changes();
        let ids: BTreeSet<_> = if target {
            changes.values().collect()
        } else {
            changes.keys().collect()
        };
        if self
            .items()
            .visible(self.now())
            .any(|item| ids.contains(&item.bot) && item.is_open())
        {
            return fail("Finish open work before transferring bot history.");
        }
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

    pub(super) fn verify(&self, peer: &str, bytes: &[u8], expected: &str) -> R<RoomTransfer> {
        let snapshot = decode_snapshot(bytes)?;
        let plan = &snapshot.plan;
        moved(&snapshot.room, &plan.mapping).map_err(board_error)?;
        plan.check(&snapshot.room.members)?;
        if snapshot.room.id != plan.id
            || snapshot.room.open_turns(None).next().is_some()
            || self.destination(peer, plan, &snapshot.room.name)?.0 != expected
        {
            return fail("The destination changed. Preview the transfer again.");
        }
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        self.transfer_files(&snapshot, true, false)?;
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

    pub(super) fn stage_board(
        &self,
        directory: &Path,
        token: &str,
        bytes: &[u8],
    ) -> R<Option<Binding>> {
        let snapshot = decode_snapshot(bytes)?;
        let changes = snapshot.plan.changes();
        let Some(history) = snapshot.history else {
            if changes.is_empty() {
                return Ok(None);
            }
            return fail("Missing bot history.");
        };
        let bots = self.bots();
        let mut items = self.items();
        let binding =
            Binding::checked(token, &items, bots.all(), &history, &changes).map_err(board_error)?;
        Archive::stage(directory, &mut items, bots.all(), &binding, history)
            .map_err(board_error)?;
        Ok(Some(binding))
    }

    fn transfer_files(&self, snapshot: &Snapshot, target: bool, commit: bool) -> R<()> {
        let root = self.file_root()?;
        let folders = self.move_folders(&snapshot.plan, target)?;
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

    pub(super) fn fence(&self, attempt: &Attempt, bytes: &[u8]) -> R<()> {
        let snapshot = source_snapshot(attempt, bytes)?;
        let _lifecycle = self.bot_moves.try_write().map_err(|_| busy())?;
        self.rooms()
            .park_source(&snapshot.room)
            .map_err(Fail::other)
    }

    pub(super) fn confirm_parked(&self, attempt: &Attempt) -> R<bool> {
        let bytes = self.transfers.store.snapshot(&attempt.digest)?;
        let snapshot = source_snapshot(attempt, &bytes)?;
        let mut rooms = self.rooms();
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
        // park_source preserves the room files and never changes the bot's memory.
        // An owner may have edited memory since parking. Leave it untouched.
        self.rooms()
            .restore_source(&snapshot.room)
            .map_err(Fail::other)
    }

    pub(super) fn install(
        &self,
        peer: &str,
        key: &str,
        token: &str,
        bytes: &[u8],
        receipt: &Receipt,
    ) -> R<()> {
        let snapshot = decode_snapshot(bytes)?;
        let directory = self.transfers.store.directory(key)?;
        let rooms = RoomTransfer::staged(&directory).map_err(Fail::other)?;
        if rooms.source() != &snapshot.plan.active(&snapshot.room).0 {
            return fail("The staged group no longer matches the source.");
        }
        match (&receipt.binding, &snapshot.history) {
            (Some(binding), Some(history)) => {
                // Recheck the saved operation, both owners, exact bot IDs and board digest.
                let bots = self.bots().all().to_vec();
                let items = self.items();
                let current =
                    Binding::checked(token, &items, &bots, history, &snapshot.plan.changes())
                        .map_err(board_error)?;
                if &current != binding {
                    return fail("The staged board no longer matches the source.");
                }
                Archive::recover(&directory, &items, binding).map_err(board_error)?;
            }
            (None, None) if snapshot.plan.changes().is_empty() => {}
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
        self.transfer_files(&snapshot, true, true)?;
        let origin = Origin {
            source: peer.into(),
            key: key.into(),
            mapping: snapshot.plan.changes(),
        };
        self.transfers
            .store
            .save(&origin_key(&snapshot.room), &origin)?;
        self.rooms()
            .apply_transfer(&rooms, &snapshot.plan.release)
            .map_err(Fail::other)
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
        .flat_map(|post| post.attachments.iter().cloned())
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
