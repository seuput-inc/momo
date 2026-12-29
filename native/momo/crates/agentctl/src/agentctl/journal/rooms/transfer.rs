//! A transfer uses the private journal, never a possibly truncated paired view.
//! The owner service keeps this plan outside room-files before switching either
//! host. Only that trusted copy may be used for a commit or recovery.
use super::*;
use crate::disk::saves::SAVES;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomTransfer {
    source: RoomRecord,
    mapping: BTreeMap<String, String>,
    lead: String,
    displaced: Vec<RoomRecord>,
}

impl RoomTransfer {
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
        || room.seen.values().any(|seq| *seq > room.last_seq)
        || room.threads.values().any(|chat| chat.trim().is_empty())
        || room.last_seq == u64::MAX
    {
        return Err("Invalid group or member record.".into());
    }
    let mut last = 0;
    let mut ids = HashSet::new();
    for post in room.messages.iter() {
        if post.id.trim().is_empty()
            || !ids.insert(&post.id)
            || post.seq <= last
            || post.seq > room.last_seq
            || post.root > post.seq
            || post.author.is_empty()
            || post.attachments.iter().any(|file| {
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
        exact_room(records(&bytes, true)?, id)
    }

    pub fn plan_transfer(
        &self,
        source: &RoomRecord,
        mapping: &BTreeMap<String, String>,
        lead: &str,
    ) -> Result<RoomTransfer, String> {
        let incoming = mapped(source, mapping, lead)?;
        let rows = self.transfer_rows()?;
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
        if !rollback {
            next.push(incoming);
        }
        self.publish_transfer(next, |file, bytes| {
            SAVES.commit(file, bytes, 0o600).map_err(|e| e.message)
        })
    }

    fn publish_transfer(
        &mut self,
        next: Vec<RoomRecord>,
        commit: impl FnOnce(&Path, &[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        if let Some(file) = &self.file {
            let bytes = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
            commit(file, &bytes)?;
        }
        self.cache = next.iter().map(|_| RoomCache::default()).collect();
        self.rooms = next;
        Ok(())
    }

    /// Refuse a stale in-memory view, an unreadable row or a deferred write.
    /// Compare persisted fields only. Restored and offline are runtime flags.
    fn transfer_rows(&self) -> Result<Vec<RoomRecord>, String> {
        if self.unreadable || !self.preserved.is_empty() {
            return Err("The group journal could not be read completely.".into());
        }
        let encoded = self.encoded()?;
        let rows = records(encoded.as_bytes(), false)?;
        if let Some(file) = &self.file {
            match read_journal(file)? {
                Some(bytes) if bytes == encoded.as_bytes() || records(&bytes, true)? == rows => {}
                None if rows.is_empty() => {}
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

fn records(bytes: &[u8], from_disk: bool) -> Result<Vec<RoomRecord>, String> {
    let mut rows: Vec<RoomRecord> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut ids = HashSet::new();
    for room in &mut rows {
        if room.id.is_empty() || room.name.is_empty() || !ids.insert(&room.id) {
            return Err("Incomplete or duplicate group in the journal.".into());
        }
        // Match Rooms::at even for a journal saved by an older writer.
        room.owner_seen.get_or_insert(room.last_seq);
    }
    if from_disk {
        // Serde accepts future fields. Refuse to silently discard them.
        let mut raw: Vec<Value> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        for (record, fields) in rows.iter().zip(&mut raw) {
            if let Some(obj) = fields.as_object_mut() {
                obj.remove("maxHandoffDepth");
                obj.remove("maxHandoffsPerTurn");
            }
            if !covered(
                fields,
                &serde_json::to_value(record).map_err(|e| e.to_string())?,
            ) {
                return Err("The group journal contains unsupported fields.".into());
            }
        }
    }
    Ok(rows)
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
