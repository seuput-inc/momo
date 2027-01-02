//! A transfer uses the private journal, never a possibly truncated paired view.
//! The owner service keeps this plan outside room-files before switching either
//! host. Only that trusted copy may be used for a commit or recovery.
use super::super::attachments::sha256_hex;
use super::*;
use crate::disk::saves::SAVES;
use std::collections::BTreeSet;

/// One optional private row in the same atomic array. No top-level room id or
/// name. Readers since v0.18.48 preserve this row without activating it.
/// Earlier writers can discard it, so this is never the only archival copy.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Transfers {
    parked_rooms: BTreeMap<String, Parked>,
    room_receipts: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Parked {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    forward: Option<String>,
    position: usize,
    room: RoomRecord,
}

impl Transfers {
    pub(super) fn parked(&self) -> impl Iterator<Item = &RoomRecord> {
        self.parked_rooms.values().map(|entry| &entry.room)
    }

    pub(super) fn reserved(&self, id: &str) -> bool {
        self.parked_rooms
            .keys()
            .any(|key| key.eq_ignore_ascii_case(id))
    }

    pub(super) fn encoded(&self) -> Result<Option<Box<RawValue>>, String> {
        if self.parked_rooms.is_empty() && self.room_receipts.is_empty() {
            return Ok(None);
        }
        serde_json::value::to_raw_value(self)
            .map(Some)
            .map_err(|e| e.to_string())
    }

    pub(super) fn extract(rows: &mut Vec<Box<RawValue>>) -> Self {
        // Leave unrecognised or damaged private rows to the normal preserved
        // row path. Neither a sweep nor a transfer can then discard data.
        // Older writers keep an unknown row at its old index, even when a
        // new group is appended after it. Never assume it is still last.
        for (at, raw) in rows.iter().enumerate().rev() {
            if let Ok(state) = serde_json::from_str::<Self>(raw.get())
                && state
                    .parked_rooms
                    .iter()
                    .all(|(id, entry)| *id == entry.room.id && validate(&entry.room).is_ok())
                && state
                    .encoded()
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.get() == raw.get())
            {
                rows.remove(at);
                return state;
            }
        }
        Self::default()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomTransfer {
    source: RoomRecord,
    mapping: BTreeMap<String, String>,
    lead: String,
    displaced: Vec<RoomRecord>,
}

impl RoomTransfer {
    fn receipt(&self) -> Result<String, String> {
        Ok(sha256_hex(
            &serde_json::to_vec(self).map_err(|e| e.to_string())?,
        ))
    }

    pub fn source(&self) -> &RoomRecord {
        &self.source
    }

    /// The original records of the groups whose membership needs owner approval.
    pub fn conflicts(&self) -> &[RoomRecord] {
        &self.displaced
    }

    /// Derive the proposed record again on recovery. Never accept edited posts.
    pub fn incoming(&self) -> Result<RoomRecord, String> {
        mapped(&self.source, &self.mapping, &self.lead)
    }

    /// `root` is a private transaction folder chosen by the owner service.
    /// Reserve a new directory before publishing. A retry may only reuse the
    /// identical snapshot, never replace the evidence needed for recovery.
    pub fn stage(&self, root: &Path) -> Result<(), String> {
        if !real_folder(root) {
            return Err("Missing or linked transfer folder.".into());
        }
        let directory = root.join("room");
        match std::fs::create_dir(&directory) {
            Ok(()) => crate::disk::tree::write_durable(&directory.join("plan.json"), |writer| {
                serde_json::to_writer(writer, self).map_err(std::io::Error::other)
            })
            .map_err(|e| e.message),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if &Self::staged(root)? == self {
                    Ok(())
                } else {
                    Err("A different group transfer is already staged.".into())
                }
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Only open the service's own staged copy, never a client-supplied path.
    pub fn staged(root: &Path) -> Result<Self, String> {
        let directory = root.join("room");
        let file = directory.join("plan.json");
        if !real_folder(root)
            || !real_folder(&directory)
            || !file
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && !disk::linked(&m))
        {
            return Err("Missing or linked transfer snapshot.".into());
        }
        let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
        let plan: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        if serde_json::to_vec(&plan).map_err(|e| e.to_string())? != bytes
            || conflicts(plan.conflicts(), &plan.incoming()?)? != plan.displaced
        {
            return Err("Invalid group transfer snapshot.".into());
        }
        Ok(plan)
    }
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn validate(room: &RoomRecord) -> Result<(), String> {
    let mut members = HashSet::new();
    if !identifier(&room.id)
        || room.name.trim().is_empty()
        || room.name.trim() != room.name
        || room.members.is_empty()
        || room.members.len() > MEMBERS_MAX
        || room
            .members
            .iter()
            .any(|id| !identifier(id) || id == "owner" || !members.insert(id))
        || room.owner_seen.is_some_and(|seq| seq > room.last_seq)
        || (room.seen.values().chain(room.asked.values())).any(|seq| *seq > room.last_seq)
        || room.threads.values().any(|chat| chat.trim().is_empty())
        || room.last_seq == u64::MAX
    {
        return Err("Invalid group or member record.".into());
    }
    let mut last = 0;
    let mut ids = HashSet::new();
    for post in room.messages.iter() {
        // This transfer format only carries room-owned uploads. Never export local
        // member paths or switch hosts with only the text of such a post.
        if post.member_files.is_some() {
            return Err(
                "This group has member attachments that cannot move to another computer.".into(),
            );
        }
        if post.id.trim().is_empty()
            || !ids.insert(&post.id)
            || post.seq <= last
            || post.seq > room.last_seq
            || post.root > post.seq
            || post.author.is_empty()
            || post.room_files().any(|file| {
                file.path.split('/').next() != Some(&room.id)
                    || file.path.contains('\\')
                    || file.at(Path::new("")).is_none()
            })
        {
            return Err("Invalid group post history.".into());
        }
        if post.turns.iter().any(|turn| {
            turn.awaiting_receipt
                || !matches!(
                    turn.state.as_str(),
                    "replied" | "passed" | "stopped" | "failed"
                )
        }) {
            return Err("The group still has unanswered requests.".into());
        }
        last = post.seq;
    }
    Ok(())
}

fn mapped(
    source: &RoomRecord,
    mapping: &BTreeMap<String, String>,
    lead: &str,
) -> Result<RoomRecord, String> {
    validate(source)?;
    let mut targets = HashSet::new();
    if mapping.len() != source.members.len()
        || source.members.iter().any(|id| !mapping.contains_key(id))
        || mapping
            .values()
            .any(|id| !identifier(id) || id == "owner" || !targets.insert(id.as_str()))
        || !targets.contains(lead)
    {
        return Err("Map every member to a distinct bot id and select a mapped leader.".into());
    }
    // A former member can still be named in a post or a retained cursor.
    // Never give that history to an unrelated new member with the same id.
    let remap = |id: &mut String| -> Result<(), String> {
        if let Some(next) = mapping.get(id) {
            id.clone_from(next);
        } else if targets.contains(id.as_str()) {
            return Err("A mapped bot id already occurs in this group's history.".into());
        }
        Ok(())
    };
    let mut room = source.clone();
    room.members.iter_mut().try_for_each(remap)?;
    room.reply_mode = format!("bot:{lead}");
    room.owner_seen.get_or_insert(room.last_seq);
    room.threads = rekey(room.threads, remap)?;
    room.seen = rekey(room.seen, remap)?;
    room.asked = rekey(room.asked, remap)?;
    room.reviews = rekey(room.reviews, remap)?;
    for review in room.reviews.values_mut() {
        remap(&mut review.lead)?;
    }
    // Names, ids, sequence numbers, chain roots, item references and contents
    // belong to the original posts. Only bot references follow their new ids.
    for post in room.messages.iter_mut() {
        remap(&mut post.author)?;
        for turn in &mut post.turns {
            remap(&mut turn.bot)?;
        }
    }
    Ok(room)
}

fn rekey<T>(
    records: BTreeMap<String, T>,
    remap: impl Fn(&mut String) -> Result<(), String>,
) -> Result<BTreeMap<String, T>, String> {
    let mut result = BTreeMap::new();
    for (mut id, value) in records {
        remap(&mut id)?;
        result.insert(id, value);
    }
    Ok(result)
}

/// Keep the other group's history, including the departing bots' private
/// cursors. Ordinary drop_member intentionally forgets those.
fn switched(before: &RoomRecord, incoming: &RoomRecord) -> RoomRecord {
    let mut room = before.clone();
    for bot in &before.members {
        if incoming.members.contains(bot) {
            room.detach_member(bot);
        }
    }
    room
}

impl Rooms {
    /// Only the exact id from the owning host is meaningful here. A name or
    /// the first of several rows with that id is never sufficient.
    pub fn export_room(&self, id: &str) -> Result<RoomRecord, String> {
        exact_room(self.transfer_rows()?, id)
    }

    /// Read an isolated copy of rooms.json. Opening it via Rooms::new would
    /// resume or expire requests and sweep files in the archive.
    pub fn export_archived(file: &Path, id: &str) -> Result<RoomRecord, String> {
        let bytes = read_journal(file)?.ok_or("Missing archived journal.")?;
        let (mut rows, transfers) = records(&bytes, true)?;
        rows.extend(transfers.parked().cloned());
        exact_room(rows, id)
    }

    /// Under the source journal lock, retain the full approved record outside
    /// the live roster. Never run remove(), which drops its attachments.
    /// Before parking, the service must durably stage the complete source and
    /// its files outside rooms.json and room-files. A downgrade to v0.18.47
    /// can lose this private row on write and sweep the files on next load.
    pub fn park_source(&mut self, expected: &RoomRecord) -> Result<(), String> {
        self.park_for(expected, None)
    }

    pub(crate) fn forwarded_to(&self, origin: &GroupOrigin) -> Option<&str> {
        let parked = self.transfers.parked_rooms.get(&origin.room)?;
        (parked.room.created_at == origin.created_at && parked.room.members.contains(&origin.bot))
            .then_some(parked.forward.as_deref())
            .flatten()
    }

    pub(crate) fn park_for(
        &mut self,
        expected: &RoomRecord,
        target: Option<&str>,
    ) -> Result<(), String> {
        validate(expected)?;
        let rows = self.transfer_rows()?;
        if let Some(parked) = self.transfers.parked_rooms.get(&expected.id) {
            return if parked.room == *expected {
                Ok(())
            } else {
                Err("A different source group is already parked.".into())
            };
        }
        let position = rows
            .iter()
            .position(|room| room == expected)
            .ok_or("The source group changed or is missing.")?;
        let mut transfers = self.transfers.clone();
        transfers.parked_rooms.insert(
            expected.id.clone(),
            Parked {
                forward: target.map(str::to_owned),
                position,
                room: expected.clone(),
            },
        );
        let mut next = self.rooms.clone();
        next.remove(position);
        self.commit_transfer(next, transfers)
    }

    /// Only the owner service may call this after the peer is fenced.
    pub fn restore_source(&mut self, expected: &RoomRecord) -> Result<(), String> {
        validate(expected)?;
        let rows = self.transfer_rows()?;
        if rows.contains(expected) {
            return Ok(());
        }
        let mut transfers = self.transfers.clone();
        let parked = transfers
            .parked_rooms
            .remove(&expected.id)
            .filter(|entry| entry.room == *expected)
            .ok_or("The parked source group changed or is missing.")?;
        if !conflicts(&rows, expected)?.is_empty() {
            return Err("A source member has joined another group.".into());
        }
        let mut next = self.rooms.clone();
        next.insert(parked.position.min(next.len()), parked.room);
        self.commit_transfer(next, transfers)
    }

    /// A post made after activation changes the record but does not undo the
    /// commit. Only the stored receipt proves which plan actually ran.
    pub fn transfer_applied(&self, plan: &RoomTransfer) -> Result<bool, String> {
        self.transfer_rows()?;
        Ok(self.transfers.room_receipts.contains(&plan.receipt()?))
    }

    pub fn plan_transfer(
        &self,
        source: &RoomRecord,
        mapping: &BTreeMap<String, String>,
        lead: &str,
    ) -> Result<RoomTransfer, String> {
        let incoming = mapped(source, mapping, lead)?;
        let rows = self.transfer_rows()?;
        if self.transfers.reserved(&incoming.id) {
            return Err("This group is parked on the target.".into());
        }
        let displaced = conflicts(&rows, &incoming)?;
        Ok(RoomTransfer {
            source: source.clone(),
            mapping: mapping.clone(),
            lead: lead.into(),
            displaced,
        })
    }

    /// One journal write for all local membership changes. A repeated commit
    /// of this exact plan is harmless even if the first reply was lost.
    pub fn apply_transfer(
        &mut self,
        plan: &RoomTransfer,
        confirmed: &[String],
    ) -> Result<(), String> {
        if confirmed.len() != plan.displaced.len()
            || plan.displaced.iter().any(|r| !confirmed.contains(&r.id))
        {
            return Err("Confirm each affected group before moving members.".into());
        }
        self.switch_transfer(plan, false)
    }

    pub fn rollback_transfer(&mut self, plan: &RoomTransfer) -> Result<(), String> {
        self.switch_transfer(plan, true)
    }

    fn switch_transfer(&mut self, plan: &RoomTransfer, rollback: bool) -> Result<(), String> {
        let incoming = plan.incoming()?;
        let mut before = self.transfer_rows()?;
        let applied = before.iter().position(|r| r.id == incoming.id);
        let receipt = plan.receipt()?;
        if self.transfers.reserved(&incoming.id)
            || applied.is_some() != self.transfers.room_receipts.contains(&receipt)
        {
            return Err("The group and transfer receipt do not match.".into());
        }
        if let Some(at) = applied {
            if before.remove(at) != incoming {
                return Err("The transferred group changed.".into());
            }
            for original in &plan.displaced {
                let room = before
                    .iter_mut()
                    .find(|r| r.id == original.id)
                    .ok_or("An affected group is missing.")?;
                if *room != switched(original, &incoming) {
                    return Err("An affected group changed after transfer.".into());
                }
                room.clone_from(original);
            }
        }
        if conflicts(&before, &incoming)? != plan.displaced {
            return Err("Group membership or history changed. Review the transfer again.".into());
        }
        if applied.is_some() != rollback {
            return Ok(());
        }
        // Keep runtime-only state of unrelated rooms.
        let mut next = self.rooms.clone();
        if let Some(at) = applied {
            next.remove(at);
        }
        for room in &mut next {
            if let Some(old) = plan.displaced.iter().find(|r| r.id == room.id) {
                *room = if rollback {
                    old.clone()
                } else {
                    switched(old, &incoming)
                };
            }
        }
        let mut transfers = self.transfers.clone();
        if rollback {
            transfers.room_receipts.remove(&receipt);
        } else {
            transfers.room_receipts.insert(receipt);
            next.push(incoming);
        }
        self.commit_transfer(next, transfers)
    }

    fn commit_transfer(
        &mut self,
        next: Vec<RoomRecord>,
        transfers: Transfers,
    ) -> Result<(), String> {
        self.publish_transfer(next, transfers, |file, bytes| {
            SAVES.commit(file, bytes, 0o600).map_err(|e| e.message)
        })
    }

    fn publish_transfer(
        &mut self,
        next: Vec<RoomRecord>,
        transfers: Transfers,
        commit: impl FnOnce(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let proposal = Rooms {
            file: self.file.clone(),
            cache: next.iter().map(|_| RoomCache::default()).collect(),
            rooms: next,
            transfers,
            preserved: Vec::new(),
            unreadable: false,
        };
        if let Some(file) = &self.file {
            commit(file, proposal.encoded()?.as_bytes())?;
        }
        *self = proposal;
        Ok(())
    }

    /// Refuse a stale in-memory view, an unreadable row or a deferred write.
    /// Compare persisted fields only. Restored and offline are runtime flags.
    fn transfer_rows(&self) -> Result<Vec<RoomRecord>, String> {
        if self.unreadable || !self.preserved.is_empty() {
            return Err("The group journal could not be read completely.".into());
        }
        let encoded = self.encoded()?;
        let (rows, transfers) = records(encoded.as_bytes(), false)?;
        if let Some(file) = &self.file {
            match read_journal(file)? {
                Some(bytes) if bytes == encoded.as_bytes() => {}
                Some(bytes) => {
                    let (saved, state) = records(&bytes, true)?;
                    if saved != rows || state != transfers {
                        return Err("The group journal changed on disk.".into());
                    }
                }
                None if rows.is_empty() && transfers == Transfers::default() => {}
                _ => return Err("The group journal changed on disk.".into()),
            }
        }
        Ok(rows)
    }
}

fn exact_room(rows: Vec<RoomRecord>, id: &str) -> Result<RoomRecord, String> {
    let room = rows
        .into_iter()
        .find(|room| room.id == id)
        .ok_or("Group id not found.")?;
    validate(&room)?;
    Ok(room)
}

fn read_journal(file: &Path) -> Result<Option<Vec<u8>>, String> {
    if SAVES.waiting_for_space(file) {
        return Err("The group journal is waiting for disk space.".into());
    }
    match file.symlink_metadata() {
        Ok(meta) if meta.is_file() && !disk::linked(&meta) => {
            std::fs::read(file).map(Some).map_err(|e| e.to_string())
        }
        Ok(_) => Err("The group journal is not a regular file.".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn records(bytes: &[u8], from_disk: bool) -> Result<(Vec<RoomRecord>, Transfers), String> {
    let mut raw: Vec<Box<RawValue>> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let transfers = Transfers::extract(&mut raw);
    let mut rows = Vec::with_capacity(raw.len());
    let mut ids = HashSet::new();
    for entry in raw {
        let mut room: RoomRecord = serde_json::from_str(entry.get()).map_err(|e| e.to_string())?;
        if room.id.is_empty()
            || room.name.is_empty()
            || transfers.reserved(&room.id)
            || !ids.insert(room.id.clone())
        {
            return Err("Incomplete or duplicate group in the journal.".into());
        }
        // Match Rooms::at even for a journal saved by an older writer.
        room.owner_seen.get_or_insert(room.last_seq);
        if from_disk {
            // Serde accepts future fields. Refuse to silently discard them.
            let mut fields: Value = serde_json::from_str(entry.get()).map_err(|e| e.to_string())?;
            if let Some(obj) = fields.as_object_mut() {
                obj.remove("maxHandoffDepth");
                obj.remove("maxHandoffsPerTurn");
            }
            if !covered(
                &fields,
                &serde_json::to_value(&room).map_err(|e| e.to_string())?,
            ) {
                return Err("The group journal contains unsupported fields.".into());
            }
        }
        rows.push(room);
    }
    Ok((rows, transfers))
}

fn covered(saved: &Value, current: &Value) -> bool {
    match (saved, current) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|now| covered(v, now))),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| covered(x, y))
        }
        _ => saved == current,
    }
}

fn conflicts(rows: &[RoomRecord], incoming: &RoomRecord) -> Result<Vec<RoomRecord>, String> {
    let mut displaced = Vec::new();
    for room in rows {
        if room.id.eq_ignore_ascii_case(&incoming.id)
            || room.name.trim().to_lowercase() == incoming.name.to_lowercase()
        {
            return Err("A group with this id or name already exists.".into());
        }
        if incoming
            .threads
            .iter()
            .any(|(bot, chat)| room.threads.get(bot) == Some(chat))
        {
            return Err("A mapped chat already belongs to another group.".into());
        }
        if room
            .members
            .iter()
            .any(|bot| incoming.members.contains(bot))
        {
            validate(room)?;
            displaced.push(room.clone());
        }
    }
    Ok(displaced)
}

#[cfg(test)]
mod tests;
